//! One pass of the updater: read the launcher's own record with proofs, run
//! the canonical rule, fetch the objects of an offered version through the
//! role `net`, and install or switch only after the rule is run again.

use super::fetch::{Peeked, Want, FETCH_LIMIT};
use super::install::{hash_of, InstallPlace, Origin, Version};
use super::install::{managed_install, Entry, Install, Journal};
use super::offer::{candidates, not_newer, offer, Decision, Facts, Offer};
use super::steps::{History, Steps};
use super::support::{self, Developer};
use super::view::version_text;
use super::view::{Running, Status, VersionView, Versions, View};
use crate::authenticode::Signature;
use crate::freshness::{unix_now, LAUNCHER_PROOF};
use crate::releases::Read;
use anyhow::{bail, ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_package::{Hash, Manifest};
use dodged_sdk_proto::ids::GameKey;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How often the launcher's own record is read again.
const WATCH: Duration = Duration::from_secs(10 * 60);
/// How quickly a deferred automatic restart retries once a game/download ends.
const RETRY_READY: Duration = Duration::from_secs(30);

type Remove = Box<dyn Fn(&[Hash]) -> Vec<Hash> + Send + Sync>;

/// The one text of a copy outside the managed install folder.
pub(super) const ELSEWHERE: &str =
    "эта копия запущена не из папки установки DODGED: её обновляет установщик";

/// The publisher of a launcher record as an address, as the page and the
/// journal show it.
fn publisher_shown(read: &Read) -> String {
    crate::core::wallet_commands::address_shown(&read.record.keys.publisher, false)
}

/// Where the updater reads and fetches; tests put their own.
pub struct Source {
    /// The launcher's own record, from the support file of the build
    /// (`support`). The updater offers only its releases; without it,
    /// nothing itself.
    pub own: Option<GameKey>,
    /// The canonical publisher and guardian keys of the own record, from the
    /// same file.
    pub developer: Option<Developer>,
    /// A proven read of a record (`ton_reads::release_record`), noted in
    /// the book of releases (`Delivery::note_release`).
    pub reads: Box<dyn Fn(GameKey) -> Result<Read> + Send + Sync>,
    /// The releases of a record the book saw current, by root: their
    /// numbers and dates in «История» (`Delivery::named_releases`).
    pub named: Box<dyn Fn(GameKey) -> crate::releases::Named + Send + Sync>,
    /// The current release of the launcher record by a proven read, its root
    /// on this disk: «Исходники» and «Сборка» save its sources
    /// (`Showcase::launcher_release`).
    pub shown: Box<dyn Fn(GameKey, Hash, Manifest) + Send + Sync>,
    /// The role's PackStore root, where fetched objects lie sealed.
    pub objects: PathBuf,
    /// Asks the role `net` for an object of release `root` and waits for
    /// it at most this long (`Delivery::fetch_and_wait`): sealed, or why not.
    pub fetch: Box<dyn Fn(Hash, ObjectSize, Hash, Duration) -> Result<(), String> + Send + Sync>,
    /// What a pass shares: the roots to announce while sharing is on and
    /// their objects, held from the showcase's sweep (`share`).
    pub seed: Box<dyn Fn(BTreeSet<Hash>, BTreeSet<Hash>) + Send + Sync>,
    /// Asks the role to remove objects of its store; those it was asked
    /// for (an object delivery holds never is).
    pub remove: Remove,
    /// The journal of the sources this updater got
    /// (`state/launcher-sources.json`).
    pub sources: PathBuf,
    /// The per-user install folder and the name of the running EXE.
    pub install: Option<InstallPlace>,
    /// The folder of the journal of installs (`state\`): it outlives the
    /// install folder.
    pub journal: PathBuf,
    /// The version of this build's file (`Cargo.toml`, in its resources
    /// too): where the installer's build stands among the releases.
    pub version: &'static str,
    /// The journal of the player's own builds (`state/builds.json`).
    pub builds: PathBuf,
}

#[derive(Clone)]
pub struct Updater {
    pub(super) source: Arc<Source>,
    status: Arc<Mutex<Status>>,
    versions: Arc<Mutex<Versions>>,
    /// The history of the last pass and the step opened last.
    pub(super) steps: Arc<Steps>,
    /// Checks, installs and switches one at a time. Never held while the
    /// objects of a version are downloaded or a native window is open.
    busy: Arc<Mutex<()>>,
    /// «Установить эту версию» runs: its window is open or its objects are
    /// downloaded. A second press does not begin a second install.
    installing: Arc<AtomicBool>,
    /// Objects of releases a pass wants: fetched after it, with `busy` free.
    pub(super) wanted: Arc<Mutex<BTreeMap<Hash, Want>>>,
    wake: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    /// «Обновлять лаунчер автоматически»: on by default in production unless
    /// disabled in Settings.
    auto: Arc<AtomicBool>,
    /// The release (hex) an install by itself was begun for in this run:
    /// not begun again, whatever its end.
    tried: Arc<Mutex<Option<String>>>,
    /// Hook notified when automatic update has a verified staged release ready
    /// to switch and restart into.
    on_ready: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    /// Hook notified whenever updater status/versions change (`main` dispatches
    /// `dodged-updater` so the banner and «Лаунчер» page refresh immediately).
    on_updated: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
}

/// What [`Updater::decide`] answers: the rule's decision, and the root and
/// the source listing of the release — none when they were not looked for, an
/// error when they are not in the store yet or not valid.
struct Decided {
    decision: Decision,
    peeked: Option<Result<Peeked>>,
}

/// [`Updater::installing`] raised by one install; lowered when it ends.
struct Installing<'a>(&'a AtomicBool);

impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Updater {
    pub fn new(source: Source) -> Self {
        Self {
            source: Arc::new(source),
            status: Arc::new(Mutex::new(Status::Checking)),
            versions: Arc::new(Mutex::new(Versions::default())),
            steps: Arc::default(),
            busy: Arc::new(Mutex::new(())),
            installing: Arc::default(),
            wanted: Arc::default(),
            wake: Arc::new(Mutex::new(None)),
            auto: Arc::default(),
            tried: Arc::default(),
            on_ready: Arc::default(),
            on_updated: Arc::default(),
        }
    }

    /// The player's choice «Обновлять лаунчер автоматически».
    pub fn set_auto(&self, on: bool) {
        if self.auto.swap(on, Ordering::AcqRel) != on {
            self.notify_updated();
        }
    }

    /// Registers a hook called when automatic updates have a verified staged
    /// release ready to restart into.
    pub fn on_ready(&self, hook: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.on_ready.lock() {
            *slot = Some(Arc::new(hook));
        }
    }

    /// Registers a hook called whenever updater status or versions change.
    pub fn on_updated(&self, hook: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.on_updated.lock() {
            *slot = Some(Arc::new(hook));
        }
    }

    pub(super) fn notify_updated(&self) {
        let hook = self.on_updated.lock().ok().and_then(|slot| slot.clone());
        if let Some(hook) = hook {
            hook();
        }
    }

    /// True when automatic updates are enabled, a canonical release is staged
    /// and still offered (`Status::Ready`), and no publisher-change alarm is up.
    pub(crate) fn should_auto_restart(&self) -> bool {
        self.auto.load(Ordering::Acquire)
            && matches!(self.status(), Status::Ready { .. })
            && self.publisher_changed().is_none()
    }

    pub(crate) fn trigger_ready(&self) {
        let hook = self.on_ready.lock().ok().and_then(|slot| slot.clone());
        if let Some(hook) = hook {
            hook();
        }
    }

    /// The lock of checks, installs and switches. A pass that panicked under
    /// it left the install folder as `launcher.json` says: the next one
    /// repairs it ([`Self::install`]), so the lock is taken on.
    pub(super) fn busy(&self) -> MutexGuard<'_, ()> {
        self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The launcher's updater: own record read with proofs, objects through
    /// the role `net` of `delivery`.
    pub fn launcher(
        delivery: &crate::delivery::Delivery,
        showcase: &crate::catalog::Showcase,
    ) -> Self {
        let (fetch, seed, remove) = (delivery.clone(), delivery.clone(), delivery.clone());
        let (shown, book, named) = (showcase.clone(), delivery.clone(), delivery.clone());
        let state = |name: &str| {
            let state = dodged_core::Paths::state_dir();
            state.map(|state| state.join(name)).unwrap_or_default()
        };
        let (install, journal) = (
            managed_install(),
            dodged_core::Paths::state_dir().unwrap_or_default(),
        );
        if let Some(place) = &install {
            Journal::move_once(&place.dir, &journal);
        }
        Self::new(Source {
            own: support::record(),
            developer: support::developer(),
            reads: Box::new(move |record| {
                let read =
                    crate::ton_reads::in_background(|| crate::ton_reads::release_record(record))?;
                if let Err(error) = book.note_release(record, read.clone()) {
                    eprintln!("launcher record read not noted: {error}");
                }
                Ok(read)
            }),
            named: Box::new(move |record| named.named_releases(record)),
            shown: Box::new(move |record, root, manifest| {
                shown.launcher_release(record, root, manifest)
            }),
            objects: dodged_net::managed_pack_root().unwrap_or_default(),
            fetch: Box::new(move |hash, size, root, limit| {
                fetch.fetch_and_wait(hash, size, root, limit)
            }),
            seed: Box::new(move |roots, objects| seed.share_launcher(roots, objects)),
            remove: Box::new(move |objects| remove.remove_objects(objects)),
            sources: state("launcher-sources.json"),
            install,
            journal,
            version: env!("CARGO_PKG_VERSION"),
            builds: state("builds.json"),
        })
    }

    /// The window has opened: the version on trial passed it, and only now
    /// the passes begin. A pass reads the network for minutes under `busy`,
    /// and the trial is counted under the same lock on the interface thread:
    /// begun earlier, the first pass would hold the window of a new version
    /// until the player closes it twice and the version is rolled back.
    pub fn window_opened(&self) {
        self.trial_passed();
        self.start();
    }

    /// Reads the launcher record now and every ~9-10 minutes, or when woken.
    /// While a verified staged update is waiting for a game/download to finish,
    /// retries `trigger_ready()` every 30 s WITHOUT re-reading TON until the
    /// regular ~9-minute cadence elapses (decision 27.11).
    pub(super) fn start(&self) {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut wake) = self.wake.lock() {
            *wake = Some(tx);
        }
        let updater = self.clone();
        let _ = std::thread::Builder::new()
            .name("dodged-updater".into())
            .spawn(move || {
                let mut due_check = true;
                let mut next_check = Instant::now();
                loop {
                    if due_check || Instant::now() >= next_check {
                        updater.check();
                        next_check = Instant::now()
                            + WATCH.saturating_sub(Duration::from_secs(30) + crate::work::jitter(30));
                        due_check = false;
                    }
                    if updater.should_auto_restart() {
                        updater.trigger_ready();
                    } else {
                        let by_itself = updater.clone();
                        // A download takes hours: the passes go on meanwhile.
                        std::thread::spawn(move || {
                            if matches!(by_itself.install_by_itself(), Ok(true)) {
                                by_itself.wake();
                            }
                        });
                    }
                    let until_check = next_check.saturating_duration_since(Instant::now());
                    let pause = if updater.should_auto_restart() {
                        RETRY_READY.min(until_check)
                    } else {
                        until_check
                    };
                    match rx.recv_timeout(pause) {
                        Ok(()) => due_check = true,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
    }

    /// Starts a pass now: something the rule reads has changed.
    pub fn wake(&self) {
        if let Some(tx) = self.wake.lock().ok().and_then(|w| w.clone()) {
            let _ = tx.send(());
        }
    }

    pub fn status(&self) -> Status {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(Status::Checking)
    }

    fn set(&self, status: Status) {
        if let Ok(mut current) = self.status.lock() {
            *current = status;
        }
        self.notify_updated();
    }

    pub fn versions(&self) -> Versions {
        self.versions.lock().map(|v| v.clone()).unwrap_or_default()
    }

    /// The steps of the page «Лаунчер» as the last pass saw them.
    pub fn history(&self) -> History {
        let history = self.steps.history.lock();
        history.map(|h| h.clone()).unwrap_or_default()
    }

    /// The install folder as `launcher.json` names it, for display.
    fn layout(&self) -> Option<Install> {
        let place = self.source.install.as_ref()?;
        Install::open(&place.dir, &place.exe).ok()
    }

    /// The journal of installs; none outside the install folder.
    pub(super) fn journal(&self) -> Option<Result<Journal>> {
        self.source.install.as_ref()?;
        Some(Journal::open(&self.source.journal))
    }

    /// When the journal noticed a change of the publisher or guardian of the
    /// own record: «Издатель записи сменился (замечено <дата>)».
    pub(super) fn publisher_changed(&self) -> Option<u32> {
        self.journal()?.ok()?.changed(self.source.own)
    }

    /// The publisher and the guardian of the own record `record` by the
    /// proven read `read` go to the journal. A damaged journal begins anew
    /// with the change noticed now ([`Journal::open_or_new`]). Noted on every
    /// read of the own record with a release, before the rule runs: in a pass
    /// ([`Self::version`]) and before an install or a restart
    /// ([`Self::fresh`]).
    fn note_publisher(&self, record: GameKey, read: &Read) {
        if self.source.install.is_none() {
            return;
        }
        let dir = &self.source.journal;
        if let Ok(mut journal) = Journal::open_or_new(dir, self.source.own, read.at) {
            if journal.note_seen(record, &read.record.keys, read.at) {
                let _ = journal.save(dir);
            }
        }
    }

    /// The install folder, repaired after a crash; the caller holds `busy`.
    pub(super) fn install(&self) -> Result<Option<Install>> {
        let Some(place) = self.source.install.as_ref() else {
            return Ok(None);
        };
        let mut install = Install::open(&place.dir, &place.exe)?;
        install.recover()?;
        Ok(Some(install))
    }

    pub fn view(&self) -> View {
        let status = self.status();
        let install = self.layout();
        let running = install.as_ref().map(Install::current);
        let built = |v: &Version| self.built(&hash_of(&v.manifest)?);
        let offered = self.versions().versions.into_iter().find(|v| {
            self.source.own == Some(v.record)
                && v.offer == Some(Offer::Offered)
                && !v.installed
                && !v.staged
                && v.problem.is_none()
        });
        let staged_version = install
            .as_ref()
            .and_then(Install::staged)
            .map(|v| v.version.clone())
            .filter(|v| !v.is_empty());
        let offered_version = offered
            .as_ref()
            .and_then(|v| v.version.clone())
            .filter(|v| !v.is_empty())
            .or(staged_version);
        let message = match (&status, offered_version.as_deref()) {
            (Status::Ready { signature, .. }, Some(version)) => {
                let base = format!("Обновление DODGED {version} готово к перезапуску");
                if matches!(signature, Signature::Invalid { .. }) {
                    format!("{base} · {}", signature.text())
                } else {
                    base
                }
            }
            (Status::Offered { installable: true }, Some(version)) => {
                format!("Доступно обновление DODGED {version}")
            }
            (Status::Downloading { .. }, Some(version)) => {
                format!("Загружаем обновление DODGED {version}…")
            }
            _ => status.message(),
        };
        View {
            state: status.state(),
            message,
            installable: install.is_some(),
            auto_update: self.auto.load(Ordering::Acquire),
            offered_record: offered.map(|v| v.record),
            offered_version,
            installed: install.as_ref().map(|i| i.current().label()),
            running: running.as_ref().map(|v| Running::of(v, built(v))),
            previous: install
                .as_ref()
                .and_then(|i| i.previous().map(Version::label)),
            publisher_changed: self.publisher_changed(),
        }
    }

    /// One pass: read the own launcher record with proofs and run the rule.
    pub fn check(&self) {
        {
            let _busy = self.busy();
            let status = self
                .check_once()
                .unwrap_or_else(|e| Status::Error(format!("{e:#}")));
            // An install shows its own state until it ends; it wakes a pass then.
            if !self.installing.load(Ordering::Acquire) {
                self.set(status);
            }
        }
        self.fetch_wanted();
    }

    fn check_once(&self) -> Result<Status> {
        let install = self.install()?;
        let installed = install.as_ref().map(Install::current);
        let own = self.source.own;
        let staged = install.as_ref().and_then(Install::staged);
        let records = candidates(own);
        let versions: Vec<VersionView> = records
            .into_iter()
            .map(|record| self.version(record, own, install.as_ref()))
            .collect();
        let status = status_of(install.as_ref(), &versions, own);
        let kept: Vec<&Version> = installed
            .iter()
            .chain(install.as_ref().and_then(Install::previous))
            .chain(staged)
            .collect();
        self.share(&kept, &versions);
        let history = self.history_of(&kept, &versions);
        if let Ok(mut snapshot) = self.steps.history.lock() {
            *snapshot = history;
        }
        if let Ok(mut snapshot) = self.versions.lock() {
            *snapshot = Versions {
                versions,
                checked_at: Some(unix_now()),
            };
        }
        Ok(status)
    }

    fn version(
        &self,
        record: GameKey,
        own: Option<GameKey>,
        install: Option<&Install>,
    ) -> VersionView {
        let installed = install.map(Install::current);
        let staged = install.and_then(Install::staged);
        let mut view = VersionView {
            record,
            game_id: None,
            release_id: None,
            manifest: None,
            activation_at: None,
            offer: None,
            conditions: None,
            text: String::new(),
            version: None,
            problem: None,
            installed: false,
            staged: false,
            built: None,
            author: None,
        };
        let read = match (self.source.reads)(record) {
            Ok(read) => read,
            Err(error) => {
                view.text = format!("Запись не прочитана в TON: {error:#}");
                return view;
            }
        };
        let Some((manifest, activation)) = read.current() else {
            view.text = "В записи нет релиза".to_owned();
            return view;
        };
        if own == Some(record) {
            self.note_publisher(record, &read);
        }
        let Some(Decided { decision, peeked }) = self.decide(record, &read, install) else {
            view.text = "В записи нет релиза".to_owned();
            return view;
        };
        if let Ok(tip) = self.tip(&manifest, None) {
            (self.source.shown)(record, manifest, tip.parsed);
        }
        let hex = hex::encode(manifest);
        view.game_id = Some(read.game_id);
        view.author = Some(publisher_shown(&read));
        view.release_id = read.record.current.as_ref().map(|r| r.release_id);
        view.manifest = Some(hex.clone());
        view.activation_at = Some(activation);
        view.text = version_text(&decision);
        view.installed = installed.is_some_and(|v| v.manifest == hex);
        view.staged = staged.is_some_and(|v| v.manifest == hex);
        view.offer = Some(decision.offer);
        view.conditions = Some(decision.conditions);
        view.built = self.built(&manifest);
        match peeked {
            Some(Ok(peeked)) => view.version = Some(peeked.root.version),
            // Not here yet is no problem of the release: the rule waits.
            Some(Err(error)) if error.root_cause().is::<crate::sources::store::NotHere>() => {}
            Some(Err(error)) => view.problem = Some(format!("{error:#}")),
            None => {}
        }
        view
    }

    /// The rule ([`offer`], policy §2) for the current release of `record`
    /// by its proven read and the facts of this pass; none — no release.
    /// `install` — the install folder, if this copy runs from it. Under `busy`
    /// only the store is read: what is missing is wanted and fetched after
    /// the pass.
    fn decide(&self, record: GameKey, read: &Read, install: Option<&Install>) -> Option<Decided> {
        let (manifest, _) = read.current()?;
        let release_id = read.record.current.as_ref()?.release_id;
        let own = self.source.own == Some(record);
        let peeked = OnceCell::new();
        // The installer's build stands among the releases of the own record
        // by the version of its file and the `version` of the release.
        let older = install.map(Install::current).is_some_and(|running| {
            let file = (own && running.record.is_none()).then_some(self.source.version);
            let version = file.and_then(|_| {
                let peeked = peeked.get_or_init(|| self.peek_here(record, &manifest));
                peeked.as_ref().ok().map(|p| p.root.version.as_str())
            });
            not_newer(&running, &record, release_id, version, file)
        });
        let failed = install.and_then(Install::failed) == Some(hex::encode(manifest).as_str());
        let listing = || {
            let peeked = peeked.get_or_init(|| self.peek_here(record, &manifest));
            (peeked.as_ref().ok()).map(|p| support::same_file(&p.files))
        };
        let sources_here = || {
            let here = self.sources_here(&manifest).is_ok();
            if !here {
                self.want(manifest, Want::Sources);
            }
            here
        };
        let facts = Facts {
            older,
            failed,
            built: self.built(&manifest).map(|build| build.matched),
            own,
            developer: self.source.developer.as_ref(),
            listing: &listing,
            sources_here: &sources_here,
            now: unix_now(),
        };
        let decision = offer(read, &facts)?;
        Some(Decided {
            decision,
            peeked: peeked.into_inner(),
        })
    }

    /// A fresh pass of the rule for the current release of `record`: the
    /// record read with proofs.
    fn fresh(&self, record: &GameKey, install: &Install) -> Result<(Read, Decision)> {
        let read = (self.source.reads)(*record)?;
        let own = self.source.own == Some(*record);
        read.current().context("в записи нет релиза")?;
        // Noted before every install and restart.
        if own {
            self.note_publisher(*record, &read);
        }
        let decided = self
            .decide(*record, &read, Some(install))
            .context("в записи нет релиза")?;
        Ok((read, decided.decision))
    }

    /// The current release of `record`, offered by a fresh pass of the rule
    /// and not the installed one. The caller holds `busy`.
    fn offered(&self, record: GameKey, install: &Install) -> Result<(Read, Hash, Decision)> {
        let (read, decision) = self.fresh(&record, install)?;
        ensure!(
            decision.offer == Offer::Offered,
            "версия не предлагается: {}",
            decision.offer.message()
        );
        let (manifest, _) = read.current().context("в записи нет релиза")?;
        ensure!(
            hex::encode(manifest) != install.current().manifest,
            "эта версия уже установлена"
        );
        Ok((read, manifest, decision))
    }

    /// «Установить эту версию»: only the current release of this build's own
    /// record, offered by the rule in a fresh pass, directly without a native
    /// confirmation window.
    pub(super) fn install_checked(&self, record: GameKey) -> Result<()> {
        ensure!(
            self.source.own == Some(record),
            "устанавливаются только релизы своей записи лаунчера"
        );
        self.install_release(record, |_, _, _, _| Ok(()))
    }

    /// «Обновлять лаунчер автоматически» (policy §2): when opted in by the
    /// user, after a pass the current release of the own record that passed
    /// the 24-hour hold and source check (and is not installed, not staged and
    /// not begun by itself in this run) is installed. Never another record, a
    /// rollback, or while the alarm «Издатель записи сменился» is up. True —
    /// staged.
    pub(super) fn install_by_itself(&self) -> Result<bool> {
        let Some(own) = self.source.own else {
            return Ok(false);
        };
        if !self.auto.load(Ordering::Acquire) || self.installing.load(Ordering::Acquire) {
            return Ok(false);
        }
        let versions = self.versions();
        let offered = versions.versions.iter().find(|v| {
            v.record == own && v.offer == Some(Offer::Offered) && !v.installed && !v.staged
        });
        let Some(manifest) = offered.and_then(|v| v.manifest.clone()) else {
            return Ok(false);
        };
        if self.publisher_changed().is_some() {
            return Ok(false);
        }
        {
            let mut tried = self.tried.lock().unwrap_or_else(PoisonError::into_inner);
            if tried.as_deref() == Some(manifest.as_str()) {
                return Ok(false);
            }
            *tried = Some(manifest);
        }
        let result = self.install_release(own, |_, manifest, _, install| {
            // Checked again on the fresh read the rule ran on.
            ensure!(
                self.publisher_changed().is_none(),
                "издатель записи сменился: установка только по кнопке"
            );
            let hex = hex::encode(manifest);
            ensure!(
                install.staged().map(|v| v.manifest.as_str()) != Some(hex.as_str()),
                "эта версия уже готова"
            );
            Ok(())
        });
        if result.is_err() && self.publisher_changed().is_none() {
            // Allow transient network errors to retry silently on the next pass.
            if let Ok(mut tried) = self.tried.lock() {
                *tried = None;
            }
        }
        result?;
        Ok(true)
    }

    /// The launcher exits: with «Обновлять лаунчер автоматически» on, the
    /// staged version of the own record the last fresh pass still offered
    /// (status «готова», no publisher-change alarm, no local build mismatch,
    /// files verified on disk) takes the place of the running one, on trial:
    /// the next start runs it. Fail-closed; never blocks shutdown on `busy`.
    pub fn switch_at_exit(&self) {
        if !self.auto.load(Ordering::Acquire) || !matches!(self.status(), Status::Ready { .. }) {
            return;
        }
        let Ok(_busy) = self.busy.try_lock() else {
            return;
        };
        if self.publisher_changed().is_some() {
            return;
        }
        let Some(own) = self.source.own else {
            return;
        };
        let versions = self.versions();
        let fresh = versions
            .checked_at
            .is_some_and(|at| unix_now().saturating_sub(at) <= LAUNCHER_PROOF);
        if !fresh {
            return;
        }
        let Ok(Some(mut install)) = self.install() else {
            return;
        };
        let Some(staged) = install.staged().cloned() else {
            return;
        };
        if staged.record != Some(own) {
            return;
        }
        let still_offered = versions.versions.iter().any(|v| {
            v.record == own
                && v.manifest.as_deref() == Some(staged.manifest.as_str())
                && v.offer == Some(Offer::Offered)
        });
        let mismatch = hash_of(&staged.manifest)
            .and_then(|hash| self.built(&hash))
            .is_some_and(|b| !b.matched);
        if still_offered && !mismatch && install.verify(&staged).is_ok() {
            if let Err(error) = install.switch_to_staged() {
                eprintln!("launcher update at exit: {error:#}");
            }
        }
    }

    /// The install of the current release of `record`: the rule offers it
    /// in a fresh pass, `gate` checks any extra preconditions, then the
    /// release is fetched and checked — with `busy` free, a download takes
    /// up to hours — and, after the rule offered that same release once more,
    /// staged next to the running version. The publisher of the record must
    /// not change during the download. The release and that publisher go to
    /// the journal of installs.
    fn install_release(
        &self,
        record: GameKey,
        gate: impl FnOnce(&Read, &Hash, &Decision, &Install) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            !self.installing.swap(true, Ordering::AcqRel),
            "Версия уже устанавливается: дождитесь конца её загрузки."
        );
        let _installing = Installing(&self.installing);
        let (read, manifest) = {
            let _busy = self.busy();
            let install = self.install()?.context(ELSEWHERE)?;
            let (read, manifest, decision) = self.offered(record, &install)?;
            gate(&read, &manifest, &decision, &install)?;
            (read, manifest)
        };
        let release_id = read.record.current.as_ref().map_or(0, |r| r.release_id);
        let label = format!("лаунчер №{}, релиз №{release_id}", read.game_id);
        // The sources it gets stay out of the cleaning until it is staged.
        let _using = self.steps.using(&[manifest]);
        self.set(Status::Downloading {
            label: label.clone(),
        });
        match self.fetch_and_stage(record, manifest, &read, label) {
            Ok(status) => {
                self.set(status);
                Ok(())
            }
            Err(error) => {
                self.set(Status::Error(format!("{error:#}")));
                Err(error)
            }
        }
    }

    /// The download of release `manifest` of `record`, confirmed in the
    /// window shown on the read `shown`, and its stage: with `busy` free
    /// while it downloads; then the rule runs again and only the release it
    /// still offers, by the same publisher, is staged and journaled.
    fn fetch_and_stage(
        &self,
        record: GameKey,
        manifest: Hash,
        shown: &Read,
        label: String,
    ) -> Result<Status> {
        let release_id = shown.record.current.as_ref().map_or(0, |r| r.release_id);
        let package = self.download(record, &manifest)?;
        // The sources stay on the disk with the version: the next
        // step is compared with them without the network.
        self.keep_sources(&manifest, FETCH_LIMIT)?;
        // The download took its time: the rule is run again, and only
        // the release it still offers is staged.
        let _busy = self.busy();
        let mut install = self.install()?.context(ELSEWHERE)?;
        let (read, current, _) = self.offered(record, &install)?;
        ensure!(
            current == manifest,
            "пока версия загружалась, запись получила новый релиз: проверяем заново"
        );
        ensure!(
            read.record.keys.publisher == shown.record.keys.publisher,
            "пока версия загружалась, издатель записи сменился: установка прервана"
        );
        let mut journal = Journal::open_or_new(&self.source.journal, self.source.own, read.at)?;
        let staged = install.stage(
            Origin {
                record,
                game_id: read.game_id,
                release_id,
                author: Some(publisher_shown(&read)),
                activation_at: read.current().map(|(_, at)| at),
            },
            &manifest,
            &package,
            &self.source.objects,
        )?;
        let signature = staged.signature.clone().unwrap_or(Signature::Unsigned);
        journal.add(Entry {
            manifest: hex::encode(manifest),
            record,
            game_id: read.game_id,
            release_id,
            publisher: publisher_shown(&read),
            at: read.at,
        });
        journal.save(&self.source.journal)?;
        Ok(Status::Ready { label, signature })
    }

    /// «Перезапустить»: a fresh pass still offers exactly the staged
    /// version of this build's own record, and its files are the verified ones.
    pub(super) fn restart_checked(&self) -> Result<PathBuf> {
        let _busy = self.busy();
        let mut install = self.install()?.context(ELSEWHERE)?;
        let staged = install
            .staged()
            .cloned()
            .context("новая версия не готова")?;
        let record = staged.record.context("у новой версии нет записи")?;
        ensure!(
            self.source.own == Some(record),
            "перезапуск допускается только в релиз своей записи лаунчера"
        );
        let (read, decision) = self.fresh(&record, &install)?;
        let current = read.current().map(|(m, _)| hex::encode(m));
        match decision.offer {
            Offer::Offered if current.as_deref() == Some(staged.manifest.as_str()) => {}
            Offer::Frozen => {
                self.wake();
                bail!("запись лаунчера заморожена: перезапуск в новую версию отменён");
            }
            other => {
                self.wake();
                bail!(
                    "версия больше не предлагается ({}): проверяем заново",
                    other.message()
                );
            }
        }
        install.switch_to_staged()?;
        Ok(install.top())
    }

    /// «Вернуть прежнюю версию» — switches directly to the kept previous
    /// version without a native confirmation window.
    pub(super) fn rollback_checked(&self) -> Result<PathBuf> {
        let _busy = self.busy();
        let mut install = self.install()?.context(ELSEWHERE)?;
        ensure!(install.previous().is_some(), "прежней версии нет");
        install.rollback()?;
        Ok(install.top())
    }

    /// The window has opened: the version on trial passed it.
    fn trial_passed(&self) {
        let _busy = self.busy();
        if let Ok(Some(mut install)) = self.install() {
            let _ = install.trial_passed();
        }
    }
}

/// The status line after a pass: a staged version of the own record ready for
/// the restart; else what the rule says of the own record's current release,
/// or why nothing is offered.
fn status_of(install: Option<&Install>, versions: &[VersionView], own: Option<GameKey>) -> Status {
    let offered = |s: &Version| {
        own.is_some()
            && s.record == own
            && versions.iter().any(|v| {
                Some(v.record) == own
                    && v.manifest.as_deref() == Some(s.manifest.as_str())
                    && v.offer == Some(Offer::Offered)
            })
    };
    let staged = install.and_then(Install::staged);
    if let Some(staged) =
        staged.filter(|s| offered(s) && install.is_some_and(|i| i.verify(s).is_ok()))
    {
        return Status::Ready {
            label: staged.label(),
            signature: staged.signature.clone().unwrap_or(Signature::Unsigned),
        };
    }
    let own_view = versions.iter().find(|v| Some(v.record) == own);
    let new = own_view.filter(|v| !v.installed);
    let label = |v: &VersionView| match v.game_id {
        Some(id) => format!("лаунчер №{id}"),
        None => "лаунчер".to_owned(),
    };
    match new.and_then(|v| Some((v, v.offer.clone()?))) {
        Some((_, Offer::Offered)) => Status::Offered {
            installable: install.is_some(),
        },
        _ if own_view
            .is_some_and(|v| matches!(v.offer, Some(Offer::Frozen | Offer::KeysChanged))) =>
        {
            let v = own_view.unwrap();
            Status::Pending {
                label: label(v),
                offer: v.offer.clone().unwrap(),
            }
        }
        Some((
            v,
            offer @ (Offer::Wait { .. }
            | Offer::NoSources
            | Offer::SupportChanged
            | Offer::Mismatch),
        )) => Status::Pending {
            label: label(v),
            offer,
        },
        _ => Status::Nothing,
    }
}
