//! The library side of the release rules (`crate::releases`, policy §2):
//! where a release is enabled, what a game page shows, the player's choices
//! and the reads that keep the gate and the alarms current.

use super::release::candidate;
use super::{Delivery, Notice};
use crate::releases::{self, Alarm, Book, Gate, Read, WizardStep};
use crate::ton_reads::TESTNET;
use dodged_ipc::ObjectHash;
use dodged_sdk_proto::ids::GameKey;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::thread;
use std::time::Duration;
use tonlib_core::TonAddress;

/// The release state of one game for its page.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseView {
    /// The record's number, once read.
    pub game_id: Option<u64>,
    pub frozen: bool,
    pub alarms: Vec<Alarm>,
    /// The launcher's wallet is the record's publisher.
    pub mine: bool,
    /// Publisher side: the current release is not in the publish journal.
    pub foreign_release: Option<String>,
    /// «Это не вы? Заморозить»: `Guard{frozen: true}` for the guardian.
    pub freeze_link: Option<String>,
    /// The guardian wizard froze the record: the publisher at that time.
    pub wizard_publisher: Option<String>,
    /// The enabled release: the manifest a rollback publishes again.
    pub installed_manifest: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReleaseChoice {
    /// «Не сейчас»: the offered release is not offered loudly again.
    Later,
    DismissAlarms,
}

/// An alarm as the window gets it: the addresses of the record as people
/// read them (the book compares the raw ones).
fn shown(alarm: Alarm) -> Alarm {
    let friendly = |raw: String| match TonAddress::from_hex_str(&raw) {
        Ok(address) => address.to_base64_url_flags(false, TESTNET),
        Err(_) => raw,
    };
    match alarm {
        Alarm::Publisher { from, to } => Alarm::Publisher {
            from: friendly(from),
            to: friendly(to),
        },
        Alarm::Guardian { from, to } => Alarm::Guardian {
            from: friendly(from),
            to: friendly(to),
        },
        other => other,
    }
}

impl Delivery {
    /// A proven read of a record: kept for the gate; its changes
    /// become alarms, and a library card keeps its current effective price.
    pub(crate) fn note_release(&self, game: GameKey, read: Read) -> Result<(), String> {
        let noted = super::lock(&self.releases)
            .note(game, read.clone())
            .map_err(|error| format!("{error:#}"))?;
        if !noted {
            return Ok(());
        }
        let (price, price_usd) = crate::ton_reads::shown_price(&read.record, read.at);
        super::lock(&self.release_errors).remove(&game);
        let library_state_dir = self
            .with_library(|library| {
                library.remember_price(game, price, price_usd)?;
                Ok(library
                    .releases()
                    .contains_key(&game)
                    .then(|| library.paths().ensure_state().ok())
                    .flatten())
            })
            .ok()
            .flatten();
        if let Some(state_dir) = library_state_dir {
            crate::ton_reads::note_free_read(&state_dir, game, &read.record, read.at);
        }
        self.tell(Notice::ReleaseRead(game, &read));
        Ok(())
    }

    /// The releases of `game` proven reads named current: «История».
    pub(crate) fn named_releases(&self, game: GameKey) -> releases::Named {
        super::lock(&self.releases).named(game)
    }

    /// The one gate of a library release (policy §2). Without a fresh read
    /// that names this release the record is read again in the background.
    pub(super) fn release_gate(&self, game: GameKey, manifest: &ObjectHash) -> Gate {
        let gate = match self.releases.lock() {
            #[cfg(test)]
            Ok(book) if book.lenient(game) => Gate::Enable,
            Ok(book) => releases::gate(book.read(game), manifest),
            Err(_) => Gate::Unchecked,
        };
        if gate == Gate::Unchecked {
            self.refresh_release(game);
        }
        gate
    }

    /// The gate before code of release `manifest` of `game` runs (its
    /// preparation or its launch): the candidate passes the gate; an
    /// enabled release runs — a frozen record keeps running what was
    /// enabled (policy §2).
    pub(crate) fn candidate_gate(&self, game: GameKey, manifest: &ObjectHash) -> Gate {
        let candidate = self
            .with_library(|library| Ok(candidate(library, game)))
            .ok()
            .flatten();
        if candidate == Some(*manifest) {
            return self.release_gate(game, manifest);
        }
        Gate::Enable
    }

    /// Explains why a candidate release is currently held, distinguishing a
    /// frozen record, a superseded release, a real TON read error, and an
    /// in-progress check.
    pub(crate) fn held_message(&self, game: GameKey, manifest: &ObjectHash) -> String {
        let (gate, fresh_other) = match self.releases.lock() {
            #[cfg(test)]
            Ok(book) if book.lenient(game) => (Gate::Enable, false),
            Ok(book) => {
                let read = book.read(game);
                let gate = releases::gate(read, manifest);
                let fresh_other = gate == Gate::Unchecked && read.is_some();
                (gate, fresh_other)
            }
            Err(_) => (Gate::Unchecked, false),
        };
        if gate == Gate::Frozen {
            return gate.message();
        }
        if fresh_other {
            return "В TON опубликован другой релиз этой игры — нажмите «Проверить релиз в TON» или обновите игру.".to_owned();
        }
        if let Some(error) = super::lock(&self.release_errors).get(&game) {
            return format!(
                "Не удалось проверить релиз в TON: {error}. Проверьте сеть и время компьютера, затем нажмите «Проверить релиз в TON»."
            );
        }
        gate.message()
    }

    /// Reads the record again off this thread, at most once every 15 s per game.
    fn refresh_release(&self, game: GameKey) {
        let due = self.refreshing.lock().is_ok_and(|mut refreshing| {
            let due = refreshing
                .get(&game)
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(15));
            if due {
                refreshing.insert(game, std::time::Instant::now());
            }
            due
        });
        // Tests read no TON: their reads come from the test sources.
        if due && !cfg!(test) {
            let state = self.clone();
            thread::spawn(move || {
                crate::ton_reads::in_background(|| {
                    state.recheck_release(game, crate::ton_reads::release_record)
                })
            });
        }
    }

    /// Explicit re-read triggered by the user: updates the release gate,
    /// continues a held release if now enabled, and reports any TON error.
    pub(crate) fn recheck_now(
        &self,
        game: GameKey,
        read_release: impl FnOnce(GameKey) -> anyhow::Result<Read>,
    ) -> Result<(), String> {
        super::lock(&self.refreshing).remove(&game);
        if let Err(error) = self.check_release(game, read_release) {
            eprintln!("release check {game}: {error}");
            super::lock(&self.release_errors).insert(game, error.clone());
            return Err(error);
        }
        if self.continue_started(game).is_ok() {
            self.tell(Notice::MayPrepare(game));
        }
        Ok(())
    }

    /// Reads the record of a library game again and what the player started
    /// goes on with it: a release the player started is enabled when the
    /// fresh read now allows (it names the release, the record is not
    /// frozen). Answers whether the record was read.
    pub(super) fn recheck_release(
        &self,
        game: GameKey,
        read_release: impl FnOnce(GameKey) -> anyhow::Result<Read>,
    ) -> bool {
        if let Err(error) = self.check_release(game, read_release) {
            eprintln!("release check {game}: {error}");
            super::lock(&self.release_errors).insert(game, error);
            return false;
        }
        if self.continue_started(game).is_ok() {
            self.tell(Notice::MayPrepare(game));
        }
        true
    }

    /// The newer release the record of an installed game names (policy §2),
    /// by its last read. None while the player's update to it is under way:
    /// the page shows that as it goes.
    pub(crate) fn update_offer(&self, game: GameKey) -> Option<releases::Offer> {
        let (installed, started) = self
            .with_library(|library| {
                let installed = library.releases().get(&game).filter(|r| r.installed);
                Ok((
                    installed.map(|r| (r.manifest, r.release_id)),
                    library.updates().get(&game).map(|update| update.manifest),
                ))
            })
            .ok()?;
        let (manifest, release_id) = installed?;
        let book = self.releases.lock().ok()?;
        let read = book.last_read(game)?;
        if started.is_some() && started == read.current().map(|current| current.0) {
            return None;
        }
        releases::offer(read, (&manifest, release_id), &book.choice(game))
    }

    /// Policy §2 while the launcher runs: the records of the library and of
    /// the publish journal are read again; a newer release is offered, a
    /// started one the fresh read allows is enabled, changes become alarms.
    /// When `only` is `Some`, reads only those keys (per-record retry of
    /// previously missed records without re-polling healthy games). Returns the
    /// keys whose read failed.
    pub(super) fn watch_releases_step(
        &self,
        only: Option<&HashSet<GameKey>>,
        read_release: impl Fn(GameKey) -> anyhow::Result<Read>,
    ) -> Vec<GameKey> {
        let games = self
            .with_library(|library| Ok(library.releases().keys().copied().collect::<Vec<_>>()))
            .unwrap_or_default();
        let mut missed = Vec::new();
        for &game in &games {
            if only.is_some_and(|set| !set.contains(&game)) {
                continue;
            }
            if !self.recheck_release(game, &read_release) {
                missed.push(game);
            }
        }
        let journal = self
            .releases
            .lock()
            .map(|book| book.journal_games())
            .unwrap_or_default();
        for game in journal.into_iter().filter(|game| !games.contains(game)) {
            if only.is_some_and(|set| !set.contains(&game)) {
                continue;
            }
            match read_release(game) {
                Ok(read) => {
                    let _ = self.note_release(game, read);
                }
                Err(_) => missed.push(game),
            }
        }
        missed
    }

    #[cfg(test)]
    pub(super) fn watch_releases(
        &self,
        read_release: impl Fn(GameKey) -> anyhow::Result<Read>,
    ) -> bool {
        self.watch_releases_step(None, read_release).is_empty()
    }

    /// True when `game` has an active undismissed alarm or a frozen record.
    pub(super) fn is_alarmed(&self, game: GameKey) -> bool {
        self.releases.lock().is_ok_and(|book| {
            !book.alarms(game).is_empty()
                || book.last_read(game).is_some_and(|r| r.record.frozen)
        })
    }

    /// The release state of a game page: alarms, the installed release and
    /// the publisher's check against `wallet`, the address of the launcher's
    /// wallet.
    pub(crate) fn release_view(
        &self,
        game: GameKey,
        wallet: Option<&TonAddress>,
    ) -> Result<ReleaseView, String> {
        let active = self.with_library(|library| {
            Ok(library
                .releases()
                .get(&game)
                .filter(|r| r.installed)
                .map(|r| r.manifest))
        })?;
        let book = super::lock(&self.releases);
        let read = book.last_read(game);
        let foreign = read.and_then(|r| releases::foreign_release(r, &book.published(game)));
        Ok(ReleaseView {
            game_id: read.map(|r| r.game_id),
            frozen: read.is_some_and(|r| r.record.frozen),
            alarms: book.alarms(game).into_iter().map(shown).collect(),
            mine: wallet
                .zip(read)
                .is_some_and(|(wallet, r)| r.record.keys.publisher == *wallet),
            foreign_release: foreign.map(hex::encode),
            freeze_link: foreign
                .map(|_| releases::freeze_link(game, TESTNET))
                .transpose()
                .map_err(|error| format!("{error:#}"))?,
            wizard_publisher: book.frozen_publisher(game),
            installed_manifest: active.map(hex::encode),
        })
    }

    /// The player's choice on a release. The local preparation it allows is
    /// started by the caller, the games module.
    pub(crate) fn release_choose(
        &self,
        game: GameKey,
        choice: ReleaseChoice,
    ) -> Result<(), String> {
        let book = |f: &dyn Fn(&mut Book) -> anyhow::Result<()>| -> Result<(), String> {
            let mut book = super::lock(&self.releases);
            f(&mut book).map_err(|error| format!("{error:#}"))
        };
        match choice {
            ReleaseChoice::Later => match self.update_offer(game) {
                Some(offer) => book(&|b| b.decline(game, offer.release_id)),
                None => Ok(()),
            },
            ReleaseChoice::DismissAlarms => book(&|b| b.dismiss(game)),
        }
    }

    /// A link of the guardian wizard, built on a fresh proven read.
    pub(crate) fn guardian_link(&self, game: GameKey, step: &WizardStep) -> Result<String, String> {
        let read = crate::ton_reads::release_record(game).map_err(|error| format!("{error:#}"))?;
        let mut book = super::lock(&self.releases);
        let frozen = book.frozen_publisher(game);
        let link = releases::wizard_link(game, step, &read, frozen.as_deref(), TESTNET)
            .map_err(|error| format!("{error:#}"))?;
        if let WizardStep::Freeze { .. } = step {
            book.wizard_froze(game, read.record.keys.publisher.to_hex())
                .map_err(|error| format!("{error:#}"))?;
        }
        book.note(game, read)
            .map_err(|error| format!("{error:#}"))?;
        Ok(link)
    }
}
