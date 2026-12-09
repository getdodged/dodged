//! BYOA в журнале библиотеки: идентичность игры из закреплённой конфигурации
//! TON, привязки локальных оригиналов по поколениям релиза и отметка
//! подготовленного поколения. Правка одного поколения не трогает другое.

use crate::{game::GameIdentity, originals::SourceBinding};
use anyhow::{ensure, Context, Result};
use dodged_sdk_proto::ids::GameKey;
use std::collections::BTreeMap;

use super::{PackHash, PackLibrary};

impl PackLibrary {
    /// Identity comes from pinned TON configuration, never package metadata;
    /// its GameSale is the record `game` names.
    pub fn bind_identity(&mut self, game: GameKey, identity: GameIdentity) -> Result<()> {
        ensure!(
            identity.game_key()? == game.0,
            "Идентичность принадлежит другой игре"
        );
        self.update_journal(|journal, _| {
            if let Some(known) = journal.identities.get(&game) {
                ensure!(
                    known == &identity,
                    "Игра принадлежит другому StoreRoot; удалите старую установку"
                );
            } else {
                journal.identities.insert(game, identity.clone());
            }
            journal.retired_games.retain(|old| old != &identity);
            Ok(())
        })
    }

    pub fn identity(&self, game: GameKey) -> Option<&GameIdentity> {
        self.journal.identities.get(&game)
    }

    pub fn pending_game_cleanup(&self) -> &[GameIdentity] {
        &self.journal.retired_games
    }

    pub fn finish_game_cleanup(&mut self, identity: &GameIdentity) -> Result<()> {
        let key = identity.key()?;
        self.update_journal(|journal, _| {
            journal.retired_games.retain(|old| old != identity);
            // A game installed again goes where the settings say then.
            if !journal.identities.values().any(|bound| bound == identity) {
                journal.folders.remove(&key);
            }
            Ok(())
        })
    }

    pub fn bindings(&self, game: GameKey, active: bool) -> BTreeMap<String, SourceBinding> {
        (if active {
            self.releases().get(&game)
        } else {
            self.chain(game)
        })
        .map(|release| release.bindings.clone())
        .unwrap_or_default()
    }

    pub fn bind_source(
        &mut self,
        game: GameKey,
        manifest: PackHash,
        binding: SourceBinding,
    ) -> Result<()> {
        ensure!(
            self.chain(game)
                .is_some_and(|release| release.manifest == manifest),
            "Релиз изменился во время проверки оригинала"
        );
        ensure!(
            self.identity(game).is_some(),
            "Не установлена идентичность игры"
        );
        self.update_journal(|journal, directory| {
            let release = journal
                .updates
                .get_mut(&game)
                .or_else(|| journal.releases.get_mut(&game))
                .context("Игра удалена")?;
            let same_data = release.bindings.get(&binding.source_id).is_some_and(|old| {
                old.product_key == binding.product_key
                    && old.variant == binding.variant
                    && old.fingerprint == binding.fingerprint
            });
            if !same_data {
                release.preparation = None;
            }
            release.bindings.insert(binding.source_id.clone(), binding);
            Self::refresh(journal, directory);
            Ok(())
        })
    }

    /// Clear a stale local choice without affecting the other release generation.
    pub fn unbind_source(
        &mut self,
        game: GameKey,
        manifest: PackHash,
        source_id: &str,
    ) -> Result<()> {
        ensure!(
            self.chain(game)
                .is_some_and(|release| release.manifest == manifest),
            "Релиз изменился во время проверки оригинала"
        );
        self.update_journal(|journal, directory| {
            let release = journal
                .updates
                .get_mut(&game)
                .or_else(|| journal.releases.get_mut(&game))
                .context("Игра удалена")?;
            if release.bindings.remove(source_id).is_some() {
                release.preparation = None;
            }
            Self::refresh(journal, directory);
            Ok(())
        })
    }

    /// Drops bindings whose source id is no longer declared by the candidate release.
    pub fn retain_sources(
        &mut self,
        game: GameKey,
        manifest: PackHash,
        declared: &[String],
    ) -> Result<()> {
        ensure!(
            self.chain(game)
                .is_some_and(|release| release.manifest == manifest),
            "Релиз изменился во время проверки оригинала"
        );
        self.update_journal(|journal, directory| {
            let release = journal
                .updates
                .get_mut(&game)
                .or_else(|| journal.releases.get_mut(&game))
                .context("Игра удалена")?;
            let before = release.bindings.len();
            release
                .bindings
                .retain(|id, _| declared.iter().any(|wanted| wanted == id));
            if release.bindings.len() != before {
                release.preparation = None;
            }
            Self::refresh(journal, directory);
            Ok(())
        })
    }

    /// The manifest and its content are retained in the same immutable CAS
    /// as payloads.
    pub fn package(&self, game: GameKey, active: bool) -> Result<dodged_package::Package> {
        let release = if active {
            self.releases().get(&game)
        } else {
            self.chain(game)
        }
        .context("Игра ещё не загружена")?;
        crate::game::read_package(&self.paths.pack_dirs(), &release.manifest)
    }

    pub fn mark_prepared(&mut self, game: GameKey, manifest: PackHash, key: String) -> Result<()> {
        ensure!(crate::is_hex64(&key), "Некорректный ключ подготовки");
        self.update_journal(|journal, directory| {
            let release = journal
                .updates
                .get_mut(&game)
                .or_else(|| journal.releases.get_mut(&game))
                .context("Игра удалена")?;
            ensure!(
                release.manifest == manifest,
                "Релиз изменился во время подготовки"
            );
            ensure!(
                !release.packs.is_empty()
                    && release.packs.iter().all(|(hash, _)| super::lies_in(directory, hash)),
                "Загрузка игры не завершена"
            );
            release.preparation = Some(key);
            Self::refresh(journal, directory);
            Ok(())
        })
    }
}
