//! The role `net` as main sees it: its process (start, what a new process is
//! told, the monitor, stop), the requests main sends and the events that come
//! back. Only a typed event of the role changes `active` and `backend_ready`.

use super::publisher::seeded_in;
use super::{lock, Delivery, DownloadState, Notice, Replies, RoleHandle};
use dodged_ipc::{Event, Fault, Limits, Mode, NetworkOptions, ObjectHash, Request};
use dodged_ipc::{FoundOffer, FIND_OFFERS_TIME, MAX_ASKED_NODES};
use dodged_roles::{PollResult, RestartPolicy, RoleError, RoleSandbox, RoleSpec, RoleSupervisor};
use dodged_sdk_proto::change::MAX_OFFERS;
use dodged_sdk_proto::ids::GameKey;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Role events handled per monitor tick at most; the rest wait for the next.
const EVENTS_PER_TICK: usize = 4096;

/// A failure of the role's process or of its channel, as the player reads
/// it: `shown` goes to the interface, the technical `cause` to the log.
fn failure(shown: &str, cause: impl std::fmt::Display) -> String {
    eprintln!("net role: {shown} ({cause})");
    shown.to_owned()
}

const NOT_STARTED: &str =
    "Сетевая роль не запустилась. Повторите действие; если не помогло, перезапустите DODGED.";
pub(super) const NO_ANSWER: &str =
    "Сетевая роль не отвечает. Повторите действие; если не помогло, перезапустите DODGED.";
const EXITED: &str = "Сетевая роль завершилась и запускается снова: загрузки продолжатся сами.";

/// What the role could not do (`Event::Error`), as the player reads it. The
/// role names the failure by its type and keeps the detail in its own log
/// (`state/net-role.log`); the text is born here.
fn fault_text(fault: Fault) -> &'static str {
    match fault {
        Fault::BadFrame => "Сетевая роль не разобрала запрос. Перезапустите DODGED.",
        Fault::StartFailed => NOT_STARTED,
        Fault::NotStarted => "Сетевая роль ещё не запущена. Повторите действие.",
        Fault::ModeNotSwitched => {
            "Раздача не переключилась. Повторите; если не помогло, перезапустите DODGED."
        }
        Fault::BadRequest => "Сетевая роль отклонила запрос: его значения вне допустимых пределов.",
        Fault::DownloadIdActive => "Эта загрузка уже идёт.",
        Fault::InstallMismatch => {
            "Установленный файл игры не совпал со скачанным: раздаваться он не будет. \
             Проверьте файлы игры."
        }
        Fault::UnknownObject => "Проверять нечего: такого файла у сетевой роли нет.",
        Fault::ObjectDamaged => {
            "Проверка нашла повреждённые части файла: они будут скачаны заново."
        }
        Fault::TooManyAnnounces => {
            "Раздаётся наибольшее число релизов сразу: ещё один не объявлен."
        }
    }
}

/// Turns raw `dodged-net` failure strings into clear Russian explanations for
/// the interface while the original technical message stays in `launcher.log`.
pub(crate) fn humanize_download_error(reason: &str) -> String {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return "Загрузка прервалась из-за ошибки сети.".to_owned();
    }
    if trimmed.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)) {
        return trimmed.to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("no verified data")
        || lower.contains("gave no verified data")
        || lower.contains("no progress")
    {
        return "Нет ответа от раздающих: файл не передаётся. Проверьте интернет/UDP или добавьте узел DHT в Настройках.".to_owned();
    }
    if lower.contains("no providers found")
        || lower.contains("no direct provider")
        || lower.contains("at least one direct peer")
        || lower.contains("no provider")
    {
        return "Не найдены раздающие для файла в сети. Подождите или добавьте узел DHT в Настройках.".to_owned();
    }
    if lower.contains("size of the object") || lower.contains("told the size") {
        return "Раздающие не сообщили размер файла. Попробуйте повторить загрузку позже."
            .to_owned();
    }
    if lower.contains("free space")
        || lower.contains("not enough space")
        || lower.contains("disk full")
        || lower.contains("os error 112")
    {
        return "Недостаточно свободного места на диске для загрузки.".to_owned();
    }
    if lower.contains("access is denied") || lower.contains("os error 5") {
        return "Нет доступа к папке библиотеки или кеша. Проверьте права на папку в Настройках."
            .to_owned();
    }
    if lower.contains("store is not attached") || lower.contains("unknown library") {
        return "Выбранная папка библиотеки сейчас недоступна. Проверьте диск в Настройках."
            .to_owned();
    }
    if lower.contains("cancel") {
        return "Загрузка отменена.".to_owned();
    }
    if lower.contains("all direct providers failed")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection lost")
        || lower.contains("cannot reach")
    {
        return "Не удалось подключиться к раздающим. Проверьте подключение к интернету и доступность UDP.".to_owned();
    }
    format!("Ошибка сети при загрузке: {trimmed}")
}

/// The answer of the role to the lookup `request_id` reaches its waiter; a
/// late answer to an expired one reaches nobody.
fn answered<T>(replies: &Mutex<Replies<T>>, request_id: u64, answer: T) {
    if let Some(waiter) = lock(replies).waiting.remove(&request_id) {
        let _ = waiter.send(answer);
    }
}

/// The request that gives the role the own offers to `game`.
fn offers_request(game: GameKey, own: Vec<Vec<u8>>) -> Request {
    Request::Offers {
        game_key: game.0,
        own,
        others: Vec::new(),
    }
}

impl Delivery {
    /// A failure of the role's process or of its channel, seen by main:
    /// `shown` stays in the status until the role reports again.
    pub fn role_failed(&self, shown: String) {
        let mut network = lock(&self.network);
        network.backend_ready = false;
        network.download_eta.reset();
        network.last_error = Some(shown);
    }

    pub fn apply_event(&self, event: Event) {
        let mut became_unreachable = false;
        {
            let mut network = lock(&self.network);
            match event {
                Event::Status {
                    mode,
                    reachability,
                    peers,
                    rates,
                    dht_unreachable,
                    ..
                } => {
                    became_unreachable = !network.dht_unreachable && dht_unreachable;
                    network.active = mode == Mode::Public;
                    network.backend_ready = true;
                    network.mode = Some(mode);
                    network.reachability = Some(reachability);
                    network.peers = peers;
                    let download_rate = rates.download_bytes_per_second;
                    network.rates = rates;
                    if network.active_downloading_games() > 0 {
                        network
                            .download_eta
                            .record(download_rate, std::time::Instant::now());
                    } else {
                        network.download_eta.reset();
                    }
                    network.dht_unreachable = dht_unreachable;
                    network.last_error = None;
                }
                Event::DownloadProgress {
                    request_id,
                    hash,
                    verified_bytes,
                    total_bytes,
                    peers,
                } => {
                    // Reservations create downloads before dispatch. Progress
                    // cannot resurrect an uninstalled request or a terminal one.
                    let Some(entry) = network.downloads.get_mut(&request_id).filter(|entry| {
                        entry.state == DownloadState::Downloading && entry.hash == hex::encode(hash)
                    }) else {
                        return;
                    };
                    entry.verified_bytes = verified_bytes.min(total_bytes);
                    entry.total_bytes = total_bytes;
                entry.peers = peers;
                entry.error = None;
                // Policy §5: a public node announces the release root from
                // its first verified group, not after the whole download.
                // Only a game's download: a showcase object is looked up
                // under a root this node does not share.
                let root = entry
                    .root
                    .filter(|_| verified_bytes > 0 && entry.game.is_some());
                drop(network);
                if let Some(root) = root {
                    self.announce(root);
                }
            }
            Event::DownloadComplete {
                request_id,
                hash,
                total_bytes,
                downloaded_bytes,
                providers_used,
            } => {
                let Some(entry) = network
                    .downloads
                    .get_mut(&request_id)
                    .filter(|d| d.hash == hex::encode(hash) && d.state != DownloadState::Failed)
                else {
                    return;
                };
                entry.hash = hex::encode(hash);
                entry.state = DownloadState::Completed;
                entry.verified_bytes = total_bytes;
                entry.total_bytes = total_bytes;
                entry.downloaded_bytes = downloaded_bytes;
                entry.providers_used = providers_used;
                entry.peers = providers_used;
                entry.error = None;
            }
            Event::DownloadFailed {
                request_id,
                hash,
                reason,
            } => {
                let hash_hex = hex::encode(hash);
                let Some(entry) = network.downloads.get_mut(&request_id).filter(|d| {
                    d.hash == hash_hex
                        && !matches!(d.state, DownloadState::Failed | DownloadState::Paused)
                }) else {
                    return;
                };
                eprintln!(
                    "download failed (req={request_id}, hash={}..): {reason}",
                    &hash_hex[..8]
                );
                entry.hash = hash_hex;
                entry.state = DownloadState::Failed;
                entry.error = Some(humanize_download_error(&reason));
                let game = entry.game;
                if let Some(game) = game {
                    network.release_install_receipts(game);
                }
            }
            Event::Error(fault) => {
                eprintln!("net role: it reports {fault:?}");
                network.backend_ready = false;
                network.last_error = Some(fault_text(fault).to_owned());
            }
            // The answer about one object of an `Accept`: its request waits.
            Event::Accepted { request_id, hash } => {
                drop(network);
                self.accept_answered(request_id, hash, Ok(()));
            }
            Event::Refused {
                request_id,
                hash,
                reason,
            } => {
                drop(network);
                self.accept_answered(request_id, hash, Err(reason));
            }
            // Who sent the verified bytes of a release: the listeners keep
            // the journal of download reports (protocol §3.5).
            Event::Delivered {
                request_id,
                hash,
                providers,
            } => {
                let release = network
                    .downloads
                    .get(&request_id)
                    .filter(|d| d.hash == hex::encode(hash))
                    .and_then(|d| d.root.and(d.game));
                drop(network);
                if let Some(game) = release {
                    self.tell(Notice::Delivered {
                        game,
                        providers: &providers,
                    });
                }
            }
            Event::ServersFound {
                request_id,
                servers,
            } => {
                drop(network);
                answered(&self.server_lookups, request_id, servers);
            }
            Event::SeedersCounted {
                request_id,
                seeders,
            } => {
                drop(network);
                answered(&self.seeder_counts, request_id, seeders);
            }
            Event::OffersFound { request_id, found } => {
                drop(network);
                answered(&self.offer_lookups, request_id, found);
            }
            Event::BoardNodes {
                request_id,
                candidates,
                silent,
            } => {
                drop(network);
                answered(&self.board_lookups, request_id, (candidates, silent));
            }
            Event::ReferralPublished { request_id, stored } => {
                drop(network);
                answered(&self.referral_publishes, request_id, stored);
            }
            Event::ReferralFound {
                request_id,
                records,
            } => {
                drop(network);
                answered(&self.referral_lookups, request_id, records);
            }
        }
        }
        #[cfg(not(test))]
        if became_unreachable {
            let state = self.clone();
            let _ = thread::Builder::new()
                .name("dodged-board-nodes".into())
                .spawn(move || state.apply_board_nodes());
        }
        #[cfg(test)]
        let _ = became_unreachable;
    }

    fn accept_answered(
        &self,
        request_id: u64,
        hash: ObjectHash,
        answer: Result<(), dodged_ipc::Refusal>,
    ) {
        if let Some(waiter) = lock(&self.acceptances).waiting.get(&request_id) {
            let _ = waiter.send((hash, answer));
        }
    }

    /// DHT sockets announced for the dedicated servers of library game
    /// `game` (`serverKey(GameKey)`, protocol §5.2), from the role's lookup
    /// node. Browsing starts an invisible role without opting into sharing.
    /// A failed role/IPC lookup is distinct from an empty result.
    pub fn find_servers(
        &self,
        game: GameKey,
        timeout: Duration,
    ) -> Result<Vec<SocketAddr>, String> {
        self.ensure_library_game(game)?;
        let request = |request_id| Request::FindServers {
            request_id,
            game_key: game.0,
        };
        let silent = "Сеть не ответила на поиск серверов. Повторите обновление.";
        self.lookup(&self.server_lookups, request, timeout, silent)
    }

    /// How many seeders the network names for release `root` now (policy §6:
    /// the order of the builds of one game), from the role's search of the
    /// root; at most [`dodged_ipc::MAX_SEEDERS_COUNTED`]. Starts an
    /// invisible role, as the showcase does for pages.
    pub fn count_seeders(&self, root: ObjectHash) -> Result<u32, String> {
        let request = |request_id| Request::CountSeeders { request_id, root };
        let silent = "Сеть не ответила на подсчёт раздающих.";
        self.lookup(&self.seeder_counts, request, Duration::from_secs(15), silent)
    }

    /// The offers to `game` other nodes give away (protocol §5.5), as the
    /// role found them: the `known` nodes first, at most
    /// [`MAX_ASKED_NODES`] in all (design §9а.8). Unchecked bytes: the
    /// caller checks each one. A role that did not answer is an error.
    pub fn find_offers(
        &self,
        game: GameKey,
        known: &[[u8; 32]],
    ) -> Result<Vec<FoundOffer>, String> {
        let known = known
            .iter()
            .take(MAX_ASKED_NODES)
            .copied()
            .collect::<Vec<_>>();
        let request = |request_id| Request::FindOffers {
            request_id,
            game_key: game.0,
            known,
        };
        let timeout = FIND_OFFERS_TIME + Duration::from_secs(5);
        let silent = "Сеть не ответила на поиск предложений.";
        self.lookup(&self.offer_lookups, request, timeout, silent)
    }

    /// The DHT nodes for a place on the Board (policy §5), as the role picks
    /// them from the uptime of its contacts — never an address of this
    /// host — and how many of `written`, the nodes the place holds now, did
    /// not answer within the hour. The contract takes any address: main
    /// checks the candidates again before it signs (`core::keeper`
    /// `set_nodes`), and a reader checks what it reads.
    pub fn board_nodes(&self, written: &[SocketAddr]) -> Result<(Vec<SocketAddr>, usize), String> {
        let written = written
            .iter()
            .take(dodged_ipc::MAX_PLACE_NODES)
            .copied()
            .collect::<Vec<_>>();
        let request = |request_id| Request::BoardNodes {
            request_id,
            written,
        };
        let silent = "Сетевая роль не назвала узлы для доски.";
        let (candidates, quiet) = self.lookup(
            &self.board_lookups,
            request,
            Duration::from_secs(10),
            silent,
        )?;
        Ok((candidates, usize::from(quiet)))
    }

    /// Publishes a signed 5-digit VIP referral record to DODGED's iroh network
    /// (local public store + closest open nodes). Works even while sharing is off.
    pub fn publish_referral(&self, code: String, signed: Vec<u8>) -> Result<u32, String> {
        let request = |request_id| Request::PublishReferral {
            request_id,
            code: code.clone(),
            signed: signed.clone(),
        };
        let timeout = dodged_ipc::FIND_REFERRAL_TIME + Duration::from_secs(4);
        let silent = "Сетевая роль не ответила на публикацию реферального кода.";
        self.lookup(&self.referral_publishes, request, timeout, silent)
    }

    /// Resolves signed records for 5-digit `code` across DODGED's iroh network
    /// (local store, direct DHT announcers, and closest open nodes).
    pub fn find_referral(&self, code: String) -> Result<Vec<Vec<u8>>, String> {
        let request = |request_id| Request::FindReferral {
            request_id,
            code: code.clone(),
        };
        let timeout = dodged_ipc::FIND_REFERRAL_TIME + Duration::from_secs(4);
        let silent = "Сеть DODGED не ответила на поиск реферального кода.";
        self.lookup(&self.referral_lookups, request, timeout, silent)
    }

    /// A lookup of the role: `request` under a new id of `replies`, its
    /// answer within `timeout`, otherwise `silent`. Browsing starts an
    /// invisible role without opting into sharing.
    fn lookup<T>(
        &self,
        replies: &Mutex<Replies<T>>,
        request: impl FnOnce(u64) -> Request,
        timeout: Duration,
        silent: &str,
    ) -> Result<T, String> {
        self.start_role()?;
        let (tx, rx) = std::sync::mpsc::channel();
        let request_id = lock(replies).wait(tx)?;
        let answer = (self.send_request(request(request_id)))
            .and_then(|()| rx.recv_timeout(timeout).map_err(|_| silent.to_owned()));
        lock(replies).waiting.remove(&request_id);
        answer
    }

    /// Asks the role to announce `root` (it does so while public), once.
    pub(super) fn announce(&self, root: ObjectHash) {
        let new = lock(&self.network).announced.insert(root);
        if new {
            let _ = self.send_request(Request::Announce { root });
        }
    }

    /// The own change offers to `game` the role gives away by `changes/1`
    /// from now on, the newest [`MAX_OFFERS`] of them (protocol §5.5):
    /// while there are any it announces `changesRoot(game)`, as a release
    /// root, and a new process of the role is told them again. Empty — none.
    pub(crate) fn give_offers(&self, game: GameKey, mut own: Vec<Vec<u8>>) {
        own.truncate(MAX_OFFERS);
        let root = dodged_sdk_proto::change::changes_root(&game.0);
        match own.is_empty() {
            true => drop(lock(&self.offers).remove(&game)),
            false => drop(lock(&self.offers).insert(game, own.clone())),
        }
        let _ = self.send_request(offers_request(game, own.clone()));
        match own.is_empty() {
            true => self.unannounce(root),
            false => self.announce(root),
        }
    }

    /// The topics of the own offers: `changesRoot` of each game with some.
    fn offer_roots(&self) -> BTreeSet<ObjectHash> {
        let offers = lock(&self.offers);
        let games = offers.keys();
        games
            .map(|game| dodged_sdk_proto::change::changes_root(&game.0))
            .collect()
    }

    /// Stops announcing `root`: its release was removed or replaced.
    pub(super) fn unannounce(&self, root: ObjectHash) {
        lock(&self.network).announced.remove(&root);
        let _ = self.send_request(Request::Unannounce { root });
    }

    /// The roots announced for games: installed releases, the releases the
    /// publisher wizard put into the store and game downloads with verified
    /// bytes. The updater's sharing never takes one of them off.
    pub(super) fn game_roots(&self) -> BTreeSet<ObjectHash> {
        let releases = self
            .with_library(|library| {
                let releases = library.releases().values();
                let releases = releases.filter(|release| release.installed);
                Ok(releases.map(|release| release.manifest).collect::<Vec<_>>())
            })
            .unwrap_or_default();
        let seeded = seeded_in(&lock(&self.releases), &self.pack_stores());
        let network = lock(&self.network);
        let downloading = network
            .downloads
            .values()
            .filter(|d| d.state == DownloadState::Downloading && d.verified_bytes > 0)
            .filter(|d| d.game.is_some())
            .filter_map(|d| d.root);
        releases
            .into_iter()
            .chain(downloading)
            .chain(seeded)
            .collect()
    }

    /// What a new role process needs after `Start`, which is always
    /// Invisible: the installed packs to serve from the library, the roots to
    /// announce (installed releases, game downloads with verified bytes and
    /// what the launcher's updater shares), a
    /// running game, the user's sharing choice in either direction and the
    /// downloads a previous process left unfinished, under their ids.
    pub(super) fn restore_requests(&self) -> Vec<Request> {
        let installed = self
            .with_library(|library| Ok(library.installed_packs()))
            .unwrap_or_default();
        let mut requests = installed
            .into_iter()
            .map(|hash| Request::InstallCommitted { hash })
            .collect::<Vec<_>>();
        let mut roots = self.game_roots();
        roots.extend(lock(&self.launcher).roots.iter().copied());
        roots.extend(self.offer_roots());
        let offers = lock(&self.offers).clone();
        let offers = offers.into_iter();
        requests.extend(offers.map(|(game, own)| offers_request(game, own)));
        requests.extend(roots.iter().map(|&root| Request::Announce { root }));
        lock(&self.network).announced = roots;
        if self.game_running.load(Ordering::Acquire) {
            requests.push(Request::GameRunning(true));
        }
        if let Some(wallet) = *lock(&self.seeder_wallet) {
            requests.push(Request::SetTipWallet(Some(wallet)));
        }
        let public = self.requested.load(Ordering::Acquire);
        requests.push(Request::SetMode(if public {
            Mode::Public
        } else {
            Mode::Invisible
        }));
        let unfinished = {
            let network = lock(&self.network);
            let downloads = network.downloads.values();
            let downloads = downloads.filter(|d| d.state == DownloadState::Downloading);
            let unfinished = downloads.filter_map(|d| {
                let hash = hex::decode(&d.hash).ok()?.try_into().ok()?;
                Some((d.request_id, d.game, hash, d.size, d.root))
            });
            unfinished.collect::<Vec<_>>()
        };
        requests.extend(self.build_download_requests(&unfinished));
        requests
    }

    /// Tells a new role process its restore set, draining any events produced
    /// while sending so the role's stdout queue cannot fill and deadlock
    /// during large startup restores. Stops immediately if the child exits or
    /// fails. Returns drained events for `monitor_role` to dispatch in order.
    fn send_restore(&self, handle: &mut RoleHandle, requests: Vec<Request>) -> Vec<PollResult> {
        // A new process knows nothing of the `Accept` an earlier one got.
        lock(&self.acceptances).waiting.clear();
        let mut drained = Vec::new();
        for request in requests {
            let mut dead = false;
            loop {
                match handle.supervisor.poll() {
                    PollResult::Running => break,
                    result => {
                        if matches!(result, PollResult::Exited(_) | PollResult::Failed(_)) {
                            dead = true;
                        }
                        drained.push(result);
                        if dead {
                            break;
                        }
                    }
                }
            }
            if dead {
                break;
            }
            if let Err(error) = handle.send(&request) {
                self.role_failed(failure(NO_ANSWER, format!("restore: {error}")));
                break;
            }
        }
        drained
    }

    fn dispatch_poll_results(&self, results: Vec<PollResult>) {
        for result in results {
            match result {
                PollResult::Event(event) => self.role_event(event),
                PollResult::Exited(status) => {
                    self.role_failed(failure(EXITED, format!("exited: {status}")))
                }
                PollResult::Failed(error) => self.role_failed(failure(NO_ANSWER, error)),
                PollResult::Running => {}
            }
        }
    }

    /// Starts the role unless it runs. `Start` is always Invisible;
    /// [`Self::restore_requests`] then applies the user's choice.
    pub(crate) fn start_role(&self) -> Result<(), String> {
        // Catalogue IPC can race startup recovery; a role without the
        // installed-pack journal would permanently miss its restore set.
        self.with_library(|_| Ok(()))?;
        {
            let mut role = lock(&self.role);
            if let Some(handle) = role.as_mut() {
                if handle
                    .supervisor
                    .is_running()
                    .map_err(|error| failure(NO_ANSWER, format!("check: {error}")))?
                {
                    return Ok(());
                }
                let _ = handle.supervisor.shutdown();
                handle.stop.store(true, Ordering::Release);
                *role = None;
            }
            let (network_paths, state) = self.with_library(|library| {
                let paths = library.paths();
                Ok((paths.prepare_network_role()?, paths.ensure_state()?))
            })?;
            // Every library: its packs and installed `common` folders to share
            // read-only (raw packs are mapped into `common` via `.slices`), and
            // its cache to download into.
            let mut read_only = network_paths.packs.clone();
            read_only.extend(network_paths.common.clone());
            let mut writable = network_paths.caches.clone();
            writable.extend([network_paths.state.clone(), network_paths.temporary.clone()]);
            let sandbox = RoleSandbox {
                profile_name: "DODGED.Net".to_owned(),
                read_only,
                writable,
                working_directory: network_paths.state.clone(),
                temp_directory: network_paths.temporary.clone(),
            };
            let board_nodes = crate::ton_reads::saved_board_nodes(&state);
            let start = Request::Start {
                mode: Mode::Invisible,
                limits: self.limits(),
                // The direct path first, a relay when hole punching fails.
                // Port mapping is asked for the public endpoint only: the
                // role opens no port while it is invisible (policy §5).
                network: NetworkOptions {
                    portmapper: true,
                    dht_bootstrap: self.dht_bootstrap(),
                    mainline: true,
                    // What the last proven read of the Board saved: a file,
                    // so the start never waits for TON (policy §5).
                    board_nodes: board_nodes.clone(),
                    relays: self.relays()?,
                },
            };
            let mut spec = RoleSpec::current_executable(start, sandbox)
                .map_err(|error| failure(NOT_STARTED, format!("locate the executable: {error}")))?
                // The role's stderr: a bounded log next to the other state.
                .with_stderr_log(state.join("net-role.log"));
            spec.args.extend(role_args(&network_paths));
            *lock(&self.role_libraries) = network_paths.libraries.clone();
            *lock(&self.booted_board_nodes) = board_nodes;
            let supervisor = RoleSupervisor::spawn(spec, RestartPolicy::default())
                .map_err(|error| failure(NOT_STARTED, format!("start: {error}")))?;
            let stop = Arc::new(AtomicBool::new(false));
            let mut handle = RoleHandle {
                supervisor,
                stop: stop.clone(),
            };
            let restore = self.restore_requests();
            let drained = self.send_restore(&mut handle, restore);
            *role = Some(handle);

            let role_state = self.role.clone();
            let state = self.clone();
            if let Err(error) = thread::Builder::new()
                .name("dodged-net-supervisor".into())
                .spawn(move || monitor_role(role_state, stop, state, drained))
            {
                if let Some(mut handle) = role.take() {
                    handle.stop.store(true, Ordering::Release);
                    let _ = handle.supervisor.shutdown();
                }
                return Err(failure(NOT_STARTED, format!("start the monitor: {error}")));
            }
        }
        Ok(())
    }

    /// The store of the library `root` in the running role, for
    /// `DownloadSpec::library`: 0 is the default library. A library the role
    /// was started without (added since, or its disk away) has none.
    pub(super) fn role_store(&self, root: &std::path::Path) -> Option<u32> {
        let default = self.with_library(|library| Ok(library.paths().library.clone()));
        if default.is_ok_and(|default| dodged_core::libraries::same_folder(&default, root)) {
            return Some(0);
        }
        let libraries = lock(&self.role_libraries);
        let place = libraries
            .iter()
            .position(|library| dodged_core::libraries::same_folder(library, root))?;
        u32::try_from(place + 1).ok()
    }

    /// If the running network role could not enter the DHT yet and TON has
    /// yielded saved Board nodes that differ from what the role booted with,
    /// restarts the role once so it uses them immediately without waiting for
    /// a launcher restart (and never loops when the same list stays unreachable).
    pub fn apply_board_nodes(&self) {
        if !self.dht_unreachable() || !self.role_running().unwrap_or(false) {
            return;
        }
        let fresh = self
            .with_library(|library| library.paths().ensure_state())
            .ok()
            .map(|state| crate::ton_reads::saved_board_nodes(&state))
            .unwrap_or_default();
        if fresh.is_empty() || fresh == *lock(&self.booted_board_nodes) {
            return;
        }
        let _ = self.stop_role();
        let _ = self.start_role();
    }

    /// Resolves the store index for `root` in the running role. If `root` is a
    /// configured library that came back online on disk after `DODGED.Net`
    /// started, restarts `DODGED.Net` once to attach it; otherwise returns a
    /// clear user-facing error instead of silently falling back or sending an
    /// invalid index.
    pub(crate) fn ensure_role_store(&self, root: &std::path::Path) -> Result<u32, String> {
        self.start_role()?;
        if let Some(index) = self.role_store(root) {
            return Ok(index);
        }
        let configured = self
            .with_library(|library| {
                Ok(library
                    .paths()
                    .libraries
                    .iter()
                    .any(|lib| dodged_core::libraries::same_folder(lib, root)))
            })
            .unwrap_or(false);
        if configured && root.is_dir() {
            let _ = self.stop_role();
            self.start_role()?;
            if let Some(index) = self.role_store(root) {
                return Ok(index);
            }
        }
        Err(format!(
            "Папка библиотеки {} недоступна сетевой роли: проверьте подключение диска или выберите другую библиотеку",
            root.display()
        ))
    }

    /// The libraries of the settings changed («Папки библиотек»): the
    /// library hears them, and with `restart` (a library was added) a
    /// running role starts again with the stores of all of them; its
    /// downloads go on under their ids.
    pub(crate) fn set_libraries(
        &self,
        libraries: Vec<std::path::PathBuf>,
        restart: bool,
    ) -> Result<(), String> {
        self.with_library(|library| {
            library.set_libraries(libraries);
            Ok(())
        })?;
        if !restart || !self.role_running()? {
            return Ok(());
        }
        self.stop_role()?;
        self.start_role()
    }

    /// Stops the role process. Called when the launcher exits and when the
    /// libraries change; the sharing toggle switches modes and a published
    /// release is handed to the running role (`publisher`): neither
    /// interrupts downloads.
    pub fn stop_role(&self) -> Result<(), String> {
        lock(&self.acceptances).waiting.clear();
        let mut role = lock(&self.role);
        if let Some(mut handle) = role.take() {
            handle.stop.store(true, Ordering::Release);
            let stopped = handle.supervisor.shutdown();
            stopped.map_err(|error| {
                failure(
                    "Сетевую роль не удалось остановить.",
                    format!("stop: {error}"),
                )
            })?;
        }
        let mut network = lock(&self.network);
        network.active = false;
        network.backend_ready = false;
        network.dht_unreachable = false;
        network.mode = Some(Mode::Invisible);
        Ok(())
    }

    pub(super) fn limits(&self) -> Limits {
        let limits = lock(&self.limits);
        Limits {
            slots: 16,
            ..limits.clone()
        }
    }

    /// The sharing button. Turning sharing on starts the role or makes a
    /// running one public; a failure leaves the choice as it was.
    pub(crate) fn set_sharing(&self, enabled: bool) -> Result<(), String> {
        let previous_requested = self.requested.swap(enabled, Ordering::AcqRel);
        // Turning sharing off only closes the public endpoint (§6): downloads keep
        // running on the invisible endpoint, so the role is not stopped here.
        let mode = if enabled {
            Mode::Public
        } else {
            Mode::Invisible
        };
        let result = match self.role_running() {
            Ok(true) => self.send_request(Request::SetMode(mode)),
            Ok(false) if enabled => self.start_role(),
            Ok(false) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            self.requested.store(previous_requested, Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    /// The saved sharing choice at launcher start: `true` only when sharing was
    /// explicitly enabled (or auto-enabled by a game requiring seeding).
    /// Sharing is off by default.
    pub fn apply_saved_sharing(&self, saved: Option<bool>) -> bool {
        let enabled = saved == Some(true);
        self.requested.store(enabled, Ordering::Release);
        enabled
    }

    /// Starts the role for the saved sharing choice (see
    /// [`Self::apply_saved_sharing`]); a failure shows in the UI.
    pub fn start_saved_sharing(&self) {
        if let Err(message) = self.start_role() {
            self.role_failed(message);
        }
    }

    /// Saved settings reach a running role at once and the next `Start` later.
    pub fn set_limits(&self, download: u64, upload: u64) -> Result<(), String> {
        {
            let mut limits = lock(&self.limits);
            limits.download_bytes_per_second = download;
            limits.upload_bytes_per_second = dodged_core::clamp_upload_limit(upload);
        }
        if self.role_running()? {
            self.send_request(Request::SetLimits(self.limits()))?;
        }
        Ok(())
    }

    /// The user's own DHT nodes from the settings. With `restart` (changed in
    /// Settings while running), a running role restarts at once with the new
    /// list (like `set_libraries`), preserving active downloads under their ids.
    pub fn set_dht_nodes(&self, nodes: Vec<String>, restart: bool) -> Result<(), String> {
        let changed = {
            let mut slot = lock(&self.dht_nodes);
            let changed = *slot != nodes;
            *slot = nodes;
            changed
        };
        if !restart || !changed || !self.role_running()? {
            return Ok(());
        }
        self.stop_role()?;
        self.start_role()
    }

    /// `Start.network.dht_bootstrap`: the user's own nodes; the role adds
    /// the public names (`mainline`) and orders the whole list (policy §5).
    pub(super) fn dht_bootstrap(&self) -> Vec<String> {
        lock(&self.dht_nodes).clone()
    }

    /// The user's own relays from the settings. With `restart` (changed in
    /// Settings while running), restarts the running role so the new relays
    /// take effect immediately without restarting the launcher.
    pub fn set_relays(&self, relays: Vec<String>, restart: bool) -> Result<(), String> {
        let changed = {
            let mut slot = lock(&self.relays);
            let changed = *slot != relays;
            *slot = relays;
            changed
        };
        if !restart || !changed || !self.role_running()? {
            return Ok(());
        }
        self.stop_role()?;
        self.start_role()
    }

    /// `Start.network.relays`: the user's own relays, then the relays of
    /// the build, each once (policy §5).
    pub(super) fn relays(&self) -> Result<Vec<String>, String> {
        let mut relays = lock(&self.relays).clone();
        for relay in dodged_net::DEFAULT_RELAYS.map(String::from) {
            if !relays.contains(&relay) {
                relays.push(relay);
            }
        }
        Ok(relays)
    }

    /// An ordinary running game pauses sharing and halves downloads in the
    /// role (§6); a game with mandatory seeding keeps seeding active while it
    /// runs. The role is told when a run begins and when it ends.
    pub(super) fn tell_game_running(&self) {
        let running = self.should_pause_sharing();
        let was_running = self.game_running.swap(running, Ordering::AcqRel);
        if was_running != running {
            if self.role_running() == Ok(true) {
                let _ = self.send_request(Request::GameRunning(running));
            }
        }
    }

    pub(crate) fn role_running(&self) -> Result<bool, String> {
        let mut role = lock(&self.role);
        role.as_mut()
            .map(|handle| handle.supervisor.is_running())
            .transpose()
            .map_err(|error| failure(NO_ANSWER, format!("check: {error}")))
            .map(|running| running.unwrap_or(false))
    }

    /// The seeder wallet of this node's public record (`tip_wallet` in the
    /// role's request). `main` puts it here at
    /// start and payment when the player changes it: a running role learns
    /// it at once, a new process after its `Start` (`restore_requests`).
    pub(crate) fn set_seeder_wallet(&self, wallet: Option<[u8; 32]>) {
        *lock(&self.seeder_wallet) = wallet;
        let _ = self.send_request(Request::SetTipWallet(wallet));
    }

    pub(super) fn send_request(&self, request: Request) -> Result<(), String> {
        #[cfg(test)]
        lock(&self.sent).push(request.clone());
        let mut role = lock(&self.role);
        let Some(handle) = role.as_mut() else {
            return Err("сетевая роль не запущена".to_owned());
        };
        handle
            .send(&request)
            .map_err(|error| failure(NO_ANSWER, format!("send a request: {error}")))
    }

    /// One event of the role, in the order everything takes it: the release
    /// it continues, the state of delivery, the listeners of `main`, the
    /// install it completes.
    pub(super) fn role_event(&self, event: Event) {
        // Packs are queued before the manifest shows as completed, so
        // the UI never sees a release with nothing left to download.
        let failed = self.continue_release(&event);
        self.apply_event(event.clone());
        // After the state: a listener reads the download as the event left it.
        self.tell(Notice::Role(&event));
        self.install_when_ready(&event);
        if let Some(failed) = failed {
            self.apply_event(failed);
        }
    }
}

/// The roots of the role process: its data root and every added library
/// with a store, in the order of the stores. Known Folders are redirected
/// inside AppContainer: these internal process arguments carry the roots
/// chosen and checked by main; the role receives no filesystem paths
/// through its public IPC.
pub(super) fn role_args(paths: &dodged_core::NetworkRolePaths) -> Vec<std::ffi::OsString> {
    let mut args = vec!["--dodged-net-root".into(), paths.root.clone().into_os_string()];
    for library in &paths.libraries {
        args.extend(["--dodged-net-library".into(), library.clone().into_os_string()]);
    }
    args
}

pub(super) fn monitor_role(
    role: Arc<Mutex<Option<RoleHandle>>>,
    stop: Arc<AtomicBool>,
    state: Delivery,
    initial: Vec<PollResult>,
) {
    if !stop.load(Ordering::Acquire) {
        state.dispatch_poll_results(initial);
    }
    while !stop.load(Ordering::Acquire) {
        let mut results = Vec::new();
        {
            let mut guard = lock(&role);
            let Some(handle) = guard.as_mut() else { break };
            // Every ready event, not one per tick: progress never lags behind.
            while results.len() < EVENTS_PER_TICK {
                match handle.supervisor.poll() {
                    PollResult::Running => break,
                    result => results.push(result),
                }
            }
        }

        if stop.load(Ordering::Acquire) {
            break;
        }
        state.dispatch_poll_results(results);

        let restart_result = {
            let mut guard = lock(&role);
            let Some(handle) = guard.as_mut() else { break };
            handle.supervisor.restart_if_due()
        };
        if matches!(restart_result, Ok(true)) {
            let requests = state.restore_requests();
            let drained = {
                let mut guard = lock(&role);
                let Some(handle) = guard.as_mut() else { break };
                state.send_restore(handle, requests)
            };
            if !stop.load(Ordering::Acquire) {
                state.dispatch_poll_results(drained);
            }
        }
        // A failed restart is shown; the monitor stays and tries again. Once
        // the budget is spent the role stays stopped: one error, and the next
        // user action (sharing button, download) starts it again.
        match restart_result {
            Ok(_) | Err(RoleError::RestartNotDue(_) | RoleError::AlreadyRunning) => {}
            Err(RoleError::RestartBudgetExhausted(attempts)) => {
                state.role_failed(format!(
                    "Сетевая роль остановлена после {attempts} сбоев подряд; \
                     она запустится снова по вашему действию"
                ));
                break;
            }
            Err(error) => {
                // If an added library folder vanished/unplugged since startup,
                // rebuild a fresh RoleSpec from currently mounted drives rather
                // than failing all retries with the stale spec.
                let missing_library = lock(&state.role_libraries)
                    .iter()
                    .any(|lib| !lib.is_dir());
                if missing_library {
                    let _ = state.stop_role();
                    if state.start_role().is_ok() {
                        break;
                    }
                }
                state.role_failed(failure(NOT_STARTED, format!("restart: {error}")));
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}
