//! The buttons «Установить» and «Играть»: each works under an operation
//! token and only past the release gate; the player's consent comes before the
//! preparer or the game, and the license check before the game.

use super::consent::{ensure_consent, Question};
use super::dep_folders;
use super::status::GameStatus;
use super::Games;
use crate::delivery::{Phase, Step};
use crate::releases::Gate;
use dodged_core::game;
use dodged_sdk_proto::ids::GameKey;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

impl Games {
    pub(super) fn prepare_game(&self, game: GameKey) -> Result<GameStatus, String> {
        // The button is where the player answers: the question is gathered
        // under the lock (no prune touches the copy of the entry EXE), the
        // window is shown without it, and the answer is kept only under the
        // lock again and while the game is still in the library.
        let question = {
            let _serial = self.delivery.serial()?;
            if !self.files_ready(game)? || self.delivery.is_busy_installing(game) {
                return Err("Дождитесь завершения загрузки игры".to_owned());
            }
            if self
                .delivery
                .operation(game)?
                .is_some_and(|job| job.active)
            {
                return Err("Сначала остановите игру".to_owned());
            }
            let plan = self.game_plan(game, false)?;
            let gate = self.delivery.candidate_gate(game, &plan.release.manifest);
            if gate != Gate::Enable {
                return Err(gate.message());
            }
            match plan.descriptor.game().prepare {
                Some(_) => Question::of(&plan).map_err(|error| format!("{error:#}"))?,
                None => None,
            }
        };
        let agreed = question
            .map(|question| question.ask(crate::core::confirm))
            .transpose()
            .map_err(|error| format!("{error:#}"))?;
        let _serial = self.delivery.serial()?;
        if !self.files_ready(game)? || self.delivery.is_busy_installing(game) {
            return Err("Дождитесь завершения загрузки игры".to_owned());
        }
        let plan = self.game_plan(game, false)?;
        let manifest = plan.release.manifest;
        let gate = self.delivery.candidate_gate(game, &manifest);
        if gate != Gate::Enable {
            return Err(gate.message());
        }
        let (token, cancel) = self
            .delivery
            .begin_operation(game, manifest, Phase::Checking)?;
        if let Some(agreed) = agreed {
            if let Err(error) = agreed.keep() {
                let message = format!("{error:#}");
                self.delivery
                    .finish_operation(game, token, Err(message.clone()));
                return Err(message);
            }
        }
        self.spawn_source_check(game, plan, token, cancel);
        self.install_status(game)
    }

    pub(super) fn run_game(
        &self,
        game: GameKey,
        connect: Option<game::ConnectServer>,
    ) -> Result<GameStatus, String> {
        let _serial = self.delivery.serial()?;
        if connect.is_some() && self.delivery.native_game_running() {
            return Err(
                "Игра уже запущена. Закройте её, чтобы подключиться к выбранному серверу."
                    .to_owned(),
            );
        }
        if self.delivery.is_busy_installing(game) {
            return Err("Дождитесь завершения проверки и установки файлов игры".to_owned());
        }
        if self
            .delivery
            .library(|library| Ok(library.updates().contains_key(&game)))?
        {
            return Err("Дождитесь завершения обновления игры".to_owned());
        }
        self.delivery.prune_local_game(game);
        let plan = self.game_plan(game, true)?;
        if plan.descriptor.manifest.is_data_only() {
            return Err(
                "Это пакет файлов: он не запускается сам по себе, его используют другие игры."
                    .to_owned(),
            );
        }
        let key = plan
            .release
            .preparation
            .clone()
            .filter(|_| plan.release.installed)
            .ok_or("Сначала завершите подготовку игры")?;
        let manifest = plan.release.manifest;
        let gate = self.delivery.candidate_gate(game, &manifest);
        if gate != Gate::Enable {
            return Err(gate.message());
        }
        enum ResolvedDep {
            Installed(GameKey, super::Plan),
            LocalFolder(GameKey, std::path::PathBuf),
        }
        let local_dep_folders = dep_folders::read_all(&plan.paths);
        let mut resolved_deps = Vec::new();
        for dep_hash in plan.descriptor.manifest.uses() {
            let dep_key = GameKey(*dep_hash);
            if self.delivery.is_busy_installing(dep_key) {
                return Err("Дождитесь завершения установки требуемого пакета файлов".to_owned());
            }
            if let Ok(dep_plan) = self.game_plan(dep_key, true) {
                if dep_plan.release.installed {
                    if !dep_plan.descriptor.manifest.uses().is_empty() {
                        return Err("Вложенные зависимости не поддерживаются".to_owned());
                    }
                    let dep_gate = self
                        .delivery
                        .candidate_gate(dep_key, &dep_plan.release.manifest);
                    if dep_gate != Gate::Enable {
                        return Err(dep_gate.message());
                    }
                    resolved_deps.push(ResolvedDep::Installed(dep_key, dep_plan));
                    continue;
                }
            }
            if let Some(local_dir) = local_dep_folders.get(&dep_key) {
                if !local_dir.is_dir() {
                    return Err(format!(
                        "Выбранная папка файлов больше недоступна: {}",
                        local_dir.display()
                    ));
                }
                resolved_deps.push(ResolvedDep::LocalFolder(dep_key, local_dir.clone()));
                continue;
            }
            return Err(
                "Сначала установите требуемый пакет файлов или укажите свою папку с файлами"
                    .to_owned(),
            );
        }
        let require_seeding = plan.descriptor.manifest.require_seeding()
            || resolved_deps.iter().any(|dep| match dep {
                ResolvedDep::Installed(_, p) => p.descriptor.manifest.require_seeding(),
                ResolvedDep::LocalFolder(_, _) => false,
            });
        if require_seeding {
            self.delivery.check_seeding_gate(true)?;
        }
        let (token, cancel, stopped_by_seeding) =
            self.delivery
                .begin_operation_with_seeding(game, manifest, Phase::Running, require_seeding)?;
        let state = self.clone();
        thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                ensure_consent(&plan, crate::core::confirm)?;
                anyhow::ensure!(
                    !cancel.load(Ordering::Acquire),
                    "game operation cancelled"
                );
                let account = crate::core::wallet_address();
                crate::ton_reads::ensure_game_access(game, account.as_ref())?;
                for dep in &resolved_deps {
                    anyhow::ensure!(
                        !cancel.load(Ordering::Acquire),
                        "game operation cancelled"
                    );
                    if let ResolvedDep::Installed(dep_key, _) = dep {
                        crate::ton_reads::ensure_game_access(*dep_key, account.as_ref())?;
                    }
                }
                anyhow::ensure!(
                    !cancel.load(Ordering::Acquire),
                    "game operation cancelled"
                );
                if require_seeding && !state.delivery.sharing_requested() {
                    anyhow::bail!("{}", crate::delivery::SEEDING_STOPPED_GAME);
                }
                crate::nvidia_profile::ensure(
                    plan.descriptor.manifest.nvidia_shader_heap(),
                    &cancel,
                );
                anyhow::ensure!(
                    !cancel.load(Ordering::Acquire),
                    "game operation cancelled"
                );
                // Counted from its start until its last process is gone (the
                // end of this closure), with or without an SDK channel: every
                // native window of the launcher pauses all its processes.
                // Only the start is under the gate, as for the preparer: the
                // checks of the files before it keep no window waiting, and a
                // game the pause cannot see does not start.
                let mounted_deps: Vec<game::MountedDependency<'_>> = resolved_deps
                    .iter()
                    .map(|dep| match dep {
                        ResolvedDep::Installed(_, p) => game::MountedDependency::Installed {
                            identity: &p.identity,
                            manifest_hash: &p.release.manifest,
                            descriptor: &p.descriptor,
                        },
                        ResolvedDep::LocalFolder(dep_key, dir) => {
                            game::MountedDependency::LocalFolder {
                                game_key: dep_key.0,
                                dir: dir.clone(),
                            }
                        }
                    })
                    .collect();
                let mut process = None;
                let mut child = game::launch(
                    &plan.paths,
                    &plan.identity,
                    &plan.release.manifest,
                    &plan.descriptor,
                    &plan.bindings,
                    &mounted_deps,
                    plan.release.release_id,
                    &key,
                    connect.as_ref(),
                    &cancel,
                    &mut |spawn| {
                        process = Some(crate::core::start_game(spawn)?);
                        Ok(())
                    },
                )
                .map_err(|error| {
                    if stopped_by_seeding.load(Ordering::Acquire) {
                        anyhow::anyhow!("{}", crate::delivery::SEEDING_STOPPED_GAME)
                    } else {
                        error
                    }
                })?;
                let process = process.ok_or_else(|| anyhow::anyhow!("the game was not started"))?;
                state.delivery.advance(game, token, Step::Launched);
                // «VIP» goes by the time played: counted while a process of
                // the game lives and is not paused by a native window, kept a
                // minute at a time and at its end.
                let mut played = PlayTime {
                    state: plan.paths.ensure_state()?,
                    game,
                    tick: std::time::Instant::now(),
                    unkept: Duration::ZERO,
                };
                if let Some(ends) = child.take_sdk() {
                    crate::core::serve_api(game, ends, played.state.clone(), process.clone());
                }
                let mut sample = (std::time::Instant::now(), Duration::ZERO);
                loop {
                    if cancel.load(Ordering::Acquire) {
                        child.kill()?;
                        child.wait()?;
                        if stopped_by_seeding.load(Ordering::Acquire) {
                            anyhow::bail!("{}", crate::delivery::SEEDING_STOPPED_GAME);
                        }
                        return Ok(());
                    }
                    if let Some(exit) = child.try_wait()? {
                        if !exit.success() {
                            return Err(child.failure(exit).into());
                        }
                        return Ok(());
                    }
                    if sample.0.elapsed() >= CPU_SAMPLE {
                        if require_seeding && !state.delivery.sharing_requested() {
                            child.kill()?;
                            child.wait()?;
                            anyhow::bail!("{}", crate::delivery::SEEDING_STOPPED_GAME);
                        }
                        if let Ok(cpu) = child.cpu_time() {
                            let busy = cpu.saturating_sub(sample.1);
                            let load = cpu_percent(busy, sample.0.elapsed());
                            state.delivery.advance(game, token, Step::Cpu(load));
                            sample = (std::time::Instant::now(), cpu);
                        }
                    }
                    played.step(!crate::core::window_open());
                    if played.unkept >= PLAY_KEPT {
                        played.keep();
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            })()
            .map_err(|error| state.operation_error(game, token, error));
            state.finish(game, token, result);
        });
        self.install_status(game)
    }
}

/// How often the time a game runs is written down.
const PLAY_KEPT: Duration = Duration::from_secs(60);

/// Longest single loop step counted as active play: a longer gap means the
/// system slept or suspended, not that the player was playing.
const PLAY_MAX_STEP: Duration = Duration::from_secs(5);

/// The time a game runs, for `state/played.json` (`dodged_core::played`):
/// whole seconds of active, unpaused execution; what is left is written
/// synchronously when the game's process is gone.
struct PlayTime {
    state: std::path::PathBuf,
    game: GameKey,
    tick: std::time::Instant,
    unkept: Duration,
}

impl PlayTime {
    fn step(&mut self, active: bool) {
        let now = std::time::Instant::now();
        let dt = now.saturating_duration_since(self.tick);
        self.tick = now;
        if active && dt <= PLAY_MAX_STEP {
            self.unkept += dt;
        }
    }

    fn keep(&mut self) {
        let seconds = self.unkept.as_secs();
        if seconds == 0 {
            return;
        }
        self.unkept -= Duration::from_secs(seconds);
        let now = crate::freshness::unix_now();
        if let Err(error) = dodged_core::played::add(&self.state, &self.game.to_hex(), now, seconds)
        {
            eprintln!("the time of a game is not kept: {error:#}");
        }
    }
}

impl Drop for PlayTime {
    fn drop(&mut self) {
        self.step(!crate::core::window_open());
        self.keep();
    }
}

/// How often the CPU load of a running game is measured.
const CPU_SAMPLE: Duration = Duration::from_secs(2);

/// The share of all logical processors a game used over `wall`, percent.
pub(super) fn cpu_percent(busy: Duration, wall: Duration) -> u8 {
    let processors = thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let share = busy.as_secs_f64() / wall.as_secs_f64().max(1e-3) / processors;
    (share * 100.0).round().clamp(0.0, 100.0) as u8
}
