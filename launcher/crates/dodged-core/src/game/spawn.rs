//! The native process of a preparer or a game: the sandbox it starts in, the
//! SDK channel, the wait with cancel and time limit, its logs and the
//! failure report.

use crate::originals::ValidatedSource;
use anyhow::{bail, ensure, Context, Result};
use dodged_sdk_proto::context;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use tempfile::TempDir;

use super::process_paths;
use super::{open_read, open_read_mode, validate_ancestors, GameFailure, PreparationProgress};

/// Owns the complete launch lifetime. Dropping the child terminates its job
/// before original inputs, immutable files and ephemeral context are released.
pub struct RunningNative {
    pub(super) child: dodged_roles::sandbox::SandboxProcess,
    pub(super) sdk: Option<SdkEnds>,
    pub(super) _sources: Vec<ValidatedSource>,
    pub(super) _pins: Vec<File>,
    pub(super) _context: TempDir,
    pub(super) logs: PathBuf,
    pub(super) output: [ChildLog; 2],
}

/// Main's ends of the SDK channel of one launch (protocol §7.3,
/// docs/sdk-for-games.md): calls come on `read`, replies go to `write`.
pub struct SdkEnds {
    pub read: File,
    pub write: File,
    /// `game-sdk.log` in the game's log folder, next to its stdout and
    /// stderr: main writes there why it refused a call (a frame carries the
    /// error code only).
    pub journal: File,
}

impl RunningNative {
    /// The SDK channel, once; main serves it while the game runs.
    pub fn take_sdk(&mut self) -> Option<SdkEnds> {
        self.sdk.take()
    }
    /// The exit status of the game's first process once every process of
    /// the game has ended.
    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.output.iter_mut().for_each(ChildLog::finish);
        }
        Ok(status)
    }
    pub fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.output.iter_mut().for_each(ChildLog::finish);
        Ok(status)
    }
    pub fn kill(&mut self) -> std::io::Result<()> {
        self.child.kill()
    }
    pub fn failure(&self, exit: ExitStatus) -> GameFailure {
        game_failure(
            &exit_text("Игра", exit),
            &self.logs,
            &["game/Player.log", "game-stderr.log", "game-stdout.log"],
        )
    }
    /// CPU time of the game so far (every process of its Job).
    pub fn cpu_time(&self) -> std::io::Result<Duration> {
        self.child.cpu_time()
    }
}

/// Exit codes of Windows itself for a process that could not start, in the
/// launcher's words: the one table of them. The launch checks the
/// libraries before the start (`pe::check_launch`); these come when it
/// could not see the cause.
const START_FAILURES: [(u32, &str); 2] = [
    (
        0xC000_0135,
        "Windows не нашла нужную ей библиотеку (DLL) ни рядом с EXE, ни в системе. Автор игры должен положить её рядом с EXE",
    ),
    (
        0xC000_007B,
        "одна из её библиотек (DLL) повреждена или собрана для другой разрядности Windows (32 или 64 бит). Автор игры должен положить рядом с EXE библиотеки той же разрядности, что и игра",
    ),
];

/// How `what` («Игра», «Подготовка») ended with `exit`.
pub(super) fn exit_text(what: &str, exit: ExitStatus) -> String {
    let code = exit.code().map(|code| code as u32);
    match START_FAILURES
        .iter()
        .find(|(known, _)| Some(*known) == code)
    {
        Some((_, reason)) => format!("{what} не запустилась: {reason}"),
        None => format!("{what} завершилась с ошибкой: {exit}"),
    }
}

pub(super) fn wait_cancel(
    child: &mut dodged_roles::sandbox::SandboxProcess,
    cancel: &AtomicBool,
    path: &Path,
    progress: &mut dyn FnMut(PreparationProgress),
    limit: Duration,
) -> Result<()> {
    let started = std::time::Instant::now();
    let mut checked = started - Duration::from_secs(1);
    let mut previous = None;
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("game operation cancelled");
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "Подготовка идёт дольше {} мин и остановлена",
                limit.as_secs().div_ceil(60)
            );
        }
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "{}", exit_text("Подготовка", status));
            return Ok(());
        }
        if checked.elapsed() >= Duration::from_millis(500) {
            checked = std::time::Instant::now();
            if let Ok(next) = read_preparation_progress(path) {
                if previous.as_ref() != Some(&next) {
                    progress(next.clone());
                    previous = Some(next);
                }
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

pub(super) fn read_preparation_progress(path: &Path) -> Result<PreparationProgress> {
    validate_ancestors(path)?;
    // The preparer replaces a closed snapshot atomically. Keep the old handle
    // readable without blocking that replacement on Windows.
    let file = open_read_mode(path, true)?;
    ensure!(file.metadata()?.len() <= 4096, "progress exceeds bound");
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4096, "progress exceeds bound");
    let mut value: PreparationProgress = serde_json::from_slice(&bytes)?;
    value.from_game = true;
    ensure!(
        matches!(value.phase.as_str(), "preparing" | "placing")
            && !value.label.is_empty()
            && value.label.chars().count() <= 120
            && !value.label.chars().any(dodged_sdk_proto::text::is_hidden)
            && value
                .total
                .is_none_or(|total| total > 0 && total <= 125_000 && value.completed <= total),
        "invalid preparation progress"
    );
    Ok(value)
}

/// Replace only our previous log leaf; never truncate through a link created
/// by a previous child. A new file also avoids retaining old sandbox grants.
pub(super) fn fresh_log(path: &Path) -> Result<File> {
    validate_ancestors(path)?;
    remove_left(path).with_context(|| format!("Не удалось удалить {}", path.display()))?;
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

/// Removes whatever a game left at `path` in a folder it may write — a file,
/// read-only too, a folder or a link — and never follows a link.
pub(super) fn remove_left(path: &Path) -> std::io::Result<()> {
    let left = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        left => left?,
    };
    if left.is_dir() {
        return fs::remove_dir_all(path);
    }
    if left.is_file() {
        let mut permissions = left.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    fs::remove_file(path).or_else(|_| fs::remove_dir(path))
}

/// The stdout or stderr of a game or a preparer keeps at most this in its
/// log and as much again in `<name>.old`: a child cannot fill the disk through
/// its output, and the newest lines, which a failure report shows, survive.
const CHILD_LOG_BYTES: u64 = 64 * 1024 * 1024;

/// The copier of one bounded log of a child.
pub(super) struct ChildLog(Option<thread::JoinHandle<()>>);
impl ChildLog {
    /// After the child has exited: its last lines reach the file. The wait is
    /// bounded, so a stray holder of the pipe cannot hang the launcher.
    pub(super) fn finish(&mut self) {
        let Some(copier) = self.0.take() else {
            return;
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !copier.is_finished() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        if copier.is_finished() {
            let _ = copier.join();
        }
    }
}

/// A fresh log at `path` (see [`fresh_log`]) and the handle a child writes
/// it through, bounded by [`CHILD_LOG_BYTES`].
pub(super) fn child_log(path: &Path) -> Result<(File, ChildLog)> {
    let mut old = path.as_os_str().to_owned();
    old.push(".old");
    drop(fresh_log(Path::new(&old))?);
    fs::remove_file(&old)?;
    drop(fresh_log(path)?);
    let (writer, copier) = dodged_roles::bounded_log(path.to_owned(), CHILD_LOG_BYTES)?;
    Ok((writer, ChildLog(Some(copier))))
}

pub(super) fn log_tail(path: &Path) -> Result<String> {
    let mut file = open_read(path)?;
    let length = file.metadata()?.len().min(64 * 1024);
    file.seek(SeekFrom::End(-(length as i64)))?;
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<_> = text.lines().rev().take(15).collect();
    let tail = lines.into_iter().rev().collect::<Vec<_>>().join("\n");
    Ok(tail
        .chars()
        .rev()
        .take(4096)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect())
}

pub(super) fn game_failure(message: &str, logs: &Path, names: &[&str]) -> GameFailure {
    // Lines stay; hidden characters inside them go (the text rule).
    let game_text = names
        .iter()
        .find_map(|name| log_tail(&logs.join(name)).ok())
        .map(|tail| {
            let lines = tail.lines().map(dodged_sdk_proto::text::clean);
            lines.collect::<Vec<_>>().join("\n").trim().to_owned()
        })
        .filter(|text| !text.is_empty());
    GameFailure {
        message: format!("{message}. Журналы: {}", logs.display()),
        game_text,
    }
}
use dodged_roles::sandbox::Channel;

/// The SDK channel and its entry of `context.json`: the game reads the
/// launcher's frames from `sdk.read` and writes its own to `sdk.write`.
pub(super) fn sdk_channel() -> Result<(Channel, context::Sdk)> {
    use std::os::windows::io::AsRawHandle;
    let channel = dodged_roles::sandbox::channel()?;
    let [read, write] = channel
        .child
        .each_ref()
        .map(|h| h.as_raw_handle() as usize as u64);
    let entry = context::Sdk { read, write };
    Ok((channel, entry))
}
/// The child ends close here; the game holds its inherited copies.
pub(super) fn sdk_ends(channel: Channel, journal: File) -> SdkEnds {
    SdkEnds {
        read: channel.read,
        write: channel.write,
        journal,
    }
}
/// The arguments of a native process: its context and, for an engine that
/// writes its own log, where to write it.
pub(super) fn native_args(
    context: PathBuf,
    player_log: Option<PathBuf>,
) -> Result<Vec<std::ffi::OsString>> {
    let mut args = vec!["--dodged-context".into(), context.into_os_string()];
    if let Some(log) = player_log {
        args.extend([
            "-logFile".into(),
            process_paths::file(&log)?.into_os_string(),
        ]);
    }
    Ok(args)
}

/// Prepares the sandbox (profile, SID, ACL grants) outside the launcher's
/// native-window gate so filesystem/ACL work never blocks dialogs and honours
/// `cancel`.
pub(super) fn prepare_native(
    spec: dodged_roles::sandbox::SandboxSpec,
    cancel: &AtomicBool,
) -> Result<dodged_roles::sandbox::PreparedSandbox> {
    dodged_roles::sandbox::prepare(spec, Some(cancel)).map_err(start_error)
}

/// Starts a prepared sandbox process, a game with its SDK `channel`.
pub(super) fn spawn_prepared(
    prepared: dodged_roles::sandbox::PreparedSandbox,
    channel: Option<&Channel>,
) -> Result<dodged_roles::sandbox::SandboxProcess> {
    let channels = channel.map(std::slice::from_ref).unwrap_or(&[]);
    prepared.spawn_with_channels(channels).map_err(start_error)
}
/// The launcher's text for a start the sandbox refused. Only two reasons get
/// words of their own; any other error keeps its text.
pub(super) fn start_error(error: std::io::Error) -> anyhow::Error {
    use dodged_roles::sandbox;
    // A game can leave a link in its own saves; say what to remove.
    if let Some(entry) = sandbox::linked_entry(&error) {
        return anyhow::anyhow!(
            "Запуску мешает ссылка в папке игры (жёсткая ссылка, junction или symlink): {}. Удалите её и запустите игру снова.",
            entry.to_string_lossy().trim_start_matches(r"\\?\")
        );
    }
    // Policy §1: a refusal of Windows itself is named as such.
    if let Some(code) = sandbox::policy_refusal(&error) {
        return anyhow::anyhow!(
            "Windows отказалась запустить файл игры: он не подписан или заблокирован (код Windows {code}). Это настройка Windows — «Интеллектуальное управление приложениями» (Smart App Control) или политика приложений администратора. Лаунчер не может её отключить и не станет."
        );
    }
    error.into()
}
