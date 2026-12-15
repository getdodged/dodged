//! Local native generations and original-asset preparation. No local paths or
//! derived bytes enter the network object store. Which records may prepare and
//! run is decided in main (`src-tauri`): the record of the pinned family, the
//! release hold, the player's consent and the license; here the installed
//! release is verified and runs in its sandbox.

mod cleanup;
mod generation;
pub mod pe;
mod process_paths;
mod spawn;

pub use cleanup::{cleanup, prune};
pub use generation::{entry_executable_copy, EntryCopy, PackEvent};
pub(crate) use generation::write_slices_file;
pub use spawn::{RunningNative, SdkEnds};

use crate::{
    originals::{self, SourceBinding, ValidatedSource},
    paths::{ensure_dir, reject_link},
    Paths,
};
use anyhow::{ensure, Context, Result};
use dodged_package::{path_key, AssetSource, Hash, Manifest, ObjectRef, OriginalAssets, Package};
use dodged_sdk_proto::context;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use cleanup::remove_generation;
use dodged_roles::sandbox::{JobProcesses, SandboxSpec};
#[cfg(test)]
use generation::materialize;
use generation::{materialize_releasing, verify_ready, verify_tree, Check};
use spawn::{
    child_log, fresh_log, game_failure, native_args, prepare_native, sdk_channel, sdk_ends,
    spawn_prepared, wait_cancel,
};

/// The two AppContainer profiles of a game, each its own SID: the game
/// itself and its preparer.
const NATIVE: &str = "Native";
const PREPARE: &str = "Prepare";
/// `key` is [`GameIdentity::key`].
fn profile_name(kind: &str, key: &str) -> String {
    format!("DODGED.{kind}.{}", &key[..40])
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GameIdentity {
    pub network: String,
    pub store_root: String,
    pub game_sale: String,
}
impl GameIdentity {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            matches!(self.network.as_str(), "ton-testnet" | "ton-mainnet"),
            "unsupported TON network"
        );
        for value in [&self.store_root, &self.game_sale] {
            let (chain, hash) = value
                .split_once(':')
                .context("expected canonical raw TON address")?;
            ensure!(
                matches!(chain, "0" | "-1") && crate::is_hex64(hash),
                "expected canonical raw TON address"
            );
        }
        Ok(())
    }
    /// `network: int32` of the family (protocol §2).
    pub fn network_id(&self) -> Result<i32> {
        self.validate()?;
        Ok(match self.network.as_str() {
            "ton-mainnet" => dodged_sdk_proto::ids::MAINNET,
            _ => dodged_sdk_proto::ids::TESTNET,
        })
    }
    /// GameKey (protocol §2): the 32 bytes of the GameSale address in chain 0.
    pub fn game_key(&self) -> Result<Hash> {
        self.validate()?;
        let hash = self
            .game_sale
            .strip_prefix("0:")
            .context("a GameSale lives in chain 0")?;
        let mut key = [0; 32];
        hex::decode_to_slice(hash, &mut key)?;
        Ok(key)
    }
    /// The folder name of this game under `local-games/`.
    pub fn key(&self) -> Result<String> {
        self.validate()?;
        Ok(blake3::hash(&serde_json::to_vec(self)?)
            .to_hex()
            .to_string())
    }
}

#[derive(Clone, Debug)]
pub struct PreparedGame {
    pub key: String,
}

/// One dependency (`payload.uses`) mounted read-only into a dependent game:
/// either a verified installed DODGED package or a user-chosen local folder.
pub enum MountedDependency<'a> {
    Installed {
        identity: &'a GameIdentity,
        manifest_hash: &'a Hash,
        descriptor: &'a Package,
    },
    LocalFolder {
        game_key: [u8; 32],
        dir: PathBuf,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparationProgress {
    pub phase: String,
    pub label: String,
    pub completed: u64,
    pub total: Option<u64>,
    /// The label comes from the preparer, not the launcher: game text, shown
    /// only inside "Сообщение игры" (reference-launcher-policy §1). Never
    /// read from the preparer's file.
    #[serde(default, skip_deserializing)]
    pub from_game: bool,
}
impl PreparationProgress {
    pub(super) fn stage(phase: &str, label: &str) -> Self {
        Self {
            phase: phase.into(),
            label: label.into(),
            completed: 0,
            total: None,
            from_game: false,
        }
    }

    pub(super) fn counted(phase: &str, label: &str, completed: u64, total: u64) -> Self {
        Self {
            phase: phase.into(),
            label: label.into(),
            completed,
            total: (total > 0).then_some(total),
            from_game: false,
        }
    }
}

/// A preparer or a game (code of the publisher) failed: the launcher's own
/// message, and apart from it the tail of that process's logs. The tail is
/// game text: it is shown only inside "Сообщение игры", never as a phrase
/// of the launcher (reference-launcher-policy §1).
#[derive(Debug)]
pub struct GameFailure {
    pub message: String,
    pub game_text: Option<String>,
}
impl std::fmt::Display for GameFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for GameFailure {}

/// The longest preparation before the launcher stops it (policy §1: no
/// hidden mining under the cover of a conversion).
pub const PREPARE_TIME_LIMIT: Duration = Duration::from_secs(3 * 60 * 60);

/// The dedicated server a launch joins, chosen in the server browser: its game
/// address and the key fingerprint of its signed `DGSRV1` beacon (protocol
/// §9). The game reads them only from `context.json` (`connect`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectServer {
    pub address: std::net::SocketAddr,
    pub fingerprint: [u8; 32],
}

impl ConnectServer {
    /// `address` is `ip:port`, `fingerprint` 64 hex digits.
    pub fn parse(address: &str, fingerprint: &str) -> Result<Self> {
        let mut key = [0u8; 32];
        hex::decode_to_slice(fingerprint, &mut key).context("server key fingerprint")?;
        Ok(Self {
            address: address.trim().parse().context("server address")?,
            fingerprint: key,
        })
    }
}

pub fn read_declaration(paths: &Paths, package: &Package) -> Result<Option<OriginalAssets>> {
    declaration_in(&paths.pack_dirs(), package)
}

/// The declaration of originals of `package` found in `dirs` (the library,
/// then the download cache), checked against it.
pub fn declaration_in(dirs: &[PathBuf], package: &Package) -> Result<Option<OriginalAssets>> {
    package
        .game()
        .original_assets
        .map(|reference| {
            let bytes = read_object(
                &locate(dirs, &reference.blake3)?,
                &reference,
                dodged_package::MAX_ORIGINAL_ASSETS_BYTES,
            )?;
            package.decode_original_assets(&bytes)
        })
        .transpose()
}

/// `<blake3>.pack` of `hash` in the first of `dirs` that has it: the
/// library, then the download cache.
fn locate(dirs: &[PathBuf], hash: &Hash) -> Result<PathBuf> {
    let name = format!("{}.pack", hex::encode(hash));
    dirs.iter()
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .with_context(|| format!("object {} is missing", hex::encode(hash)))
}

/// A verified release root and its length in bytes.
pub fn read_manifest(dirs: &[PathBuf], hash: &Hash) -> Result<(Manifest, u64)> {
    let file = open_read(&locate(dirs, hash)?)?;
    let mut bytes = Vec::new();
    file.take(dodged_package::MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok((Manifest::decode_verified(hash, &bytes)?, bytes.len() as u64))
}

/// The verified manifest and content of a release.
pub fn read_package(dirs: &[PathBuf], hash: &Hash) -> Result<Package> {
    let (manifest, _) = read_manifest(dirs, hash)?;
    read_package_with_manifest(dirs, manifest)
}

/// The verified content of a release whose manifest has already been read.
pub fn read_package_with_manifest(dirs: &[PathBuf], manifest: Manifest) -> Result<Package> {
    let content = manifest.game().context("not a game manifest")?.content;
    let bytes = read_object(
        &locate(dirs, &content.blake3)?,
        &content,
        dodged_package::MAX_CONTENT_BYTES,
    )?;
    Package::new(manifest, &bytes)
}

/// Call outside the library journal lock; commit `key` only if the caller's
/// install operation and manifest are still current when this returns.
/// Reports its stages to `progress` and starts the preparer through `start`:
/// `start` calls `spawn` once — it starts the preparer and names its
/// processes — and may hold the start back and count the processes while
/// they run.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn prepare_with_progress(
    paths: &Paths,
    identity: &GameIdentity,
    manifest_hash: &Hash,
    descriptor: &Package,
    bindings: &BTreeMap<String, SourceBinding>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(PreparationProgress),
    start: &mut dyn FnMut(&mut dyn FnMut() -> Result<JobProcesses>) -> Result<()>,
) -> Result<PreparedGame> {
    prepare_releasing(
        paths,
        identity,
        manifest_hash,
        descriptor,
        bindings,
        None,
        &|_| false,
        &mut |_| {},
        cancel,
        progress,
        start,
    )
}

/// Materializes and prepares `descriptor`, stream-deleting pure-Raw `.pack`
/// files approved by `can_release` right after their last block is written and
/// writing `.slices` maps once the generation commits, so peak disk usage stays
/// near 1× game size. When `previous_manifest` is supplied for a plain release
/// (without a BYOA preparer), verified unchanged files are copied from the
/// active release instead of unpacked again (keeping `link_count == 1`). `on_pack_event` reports newly
/// written `.slices` (to commit immediately in the network role before BYOA
/// preparation runs) and any `.pack`/`.slices` dropped on damage or abort (so
/// the network role forgets them and retry fetches cleanly).
#[allow(clippy::too_many_arguments)]
pub fn prepare_releasing(
    paths: &Paths,
    identity: &GameIdentity,
    manifest_hash: &Hash,
    descriptor: &Package,
    bindings: &BTreeMap<String, SourceBinding>,
    previous_manifest: Option<&Hash>,
    can_release: &dyn Fn(Hash) -> bool,
    on_pack_event: &mut dyn FnMut(PackEvent),
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(PreparationProgress),
    start: &mut dyn FnMut(&mut dyn FnMut() -> Result<JobProcesses>) -> Result<()>,
) -> Result<PreparedGame> {
    progress(PreparationProgress::stage(
        "originals",
        "Проверяем оригинальные файлы",
    ));
    authorize(identity, cancel)?;
    let descriptor = verified_package(paths, identity, manifest_hash, descriptor)?;
    let declaration = read_declaration(paths, &descriptor)?;
    let sources = open_sources(
        declaration.as_ref(),
        bindings,
        cancel,
        originals::reopen_source_with_cancel,
    )?;
    let key = preparation_key(identity, &descriptor, &sources)?;
    let layout = Layout::new(paths, identity)?;
    let outputs = declaration
        .as_ref()
        .map(|d| d.outputs.as_slice())
        .unwrap_or(&[]);
    progress(PreparationProgress::stage(
        "installing",
        "Проверяем и устанавливаем файлы игры",
    ));
    // Reuse unchanged payload files by copying verified bytes from the previous
    // release rather than hard-linking across generations, keeping `link_count == 1`
    // everywhere (required by AppContainer `DODGED.Net` and `DODGED.Prepare`).
    let previous = outputs.is_empty().then_some(previous_manifest).flatten();
    let code = materialize_releasing(
        paths,
        &layout,
        manifest_hash,
        &descriptor,
        previous,
        can_release,
        on_pack_event,
        cancel,
        progress,
    )?;
    let target = layout.prepared.join(&key);
    if target.try_exists()? {
        progress(PreparationProgress::stage(
            "verifying",
            "Проверяем ранее подготовленные данные",
        ));
        if verify_ready(&target, &key, outputs, cancel, Check::Whole).is_ok() {
            return Ok(PreparedGame { key });
        }
        cancelled(cancel)?;
        remove_generation(&layout.prepared, &target)?;
    }
    let stage = layout.work_dir("prepare-")?;
    let output = stage.path().join("data");
    ensure_dir(&output)?;
    dodged_roles::sandbox::pregrant_directory(&profile_name(NATIVE, &layout.key), &output, false)?;
    if !outputs.is_empty() {
        let preparer = descriptor
            .game()
            .prepare
            .as_ref()
            .context("declared outputs require a preparer")?;
        let context = layout.work_dir("context-")?;
        let metadata = context.path().join("metadata");
        let temporary = context.path().join("temp");
        ensure_dir(&metadata)?;
        ensure_dir(&temporary)?;
        let context_path = metadata.join("context.json");
        write_json_new(
            &context_path,
            &context::PrepareContext {
                schema: context::SCHEMA,
                inputs: input_context(&sources),
                output_dir: output.clone(),
            },
        )?;
        let (stdout_file, mut stdout_log) = child_log(&layout.logs.join("prepare-stdout.log"))?;
        let (stderr_file, mut stderr_log) = child_log(&layout.logs.join("prepare-stderr.log"))?;
        let _code_pins = verify_tree(&code, descriptor.files(), cancel, Check::Whole)?;
        pe::check_launch(&join_relative(&code, &preparer.entrypoint))?;
        let profile = profile_name(PREPARE, &layout.key);
        progress(PreparationProgress::stage(
            "preparing",
            "Запускаем подготовку данных из оригиналов",
        ));
        let mut child = {
            let mut spec = SandboxSpec::preparer(
                &profile,
                join_relative(&code, &preparer.entrypoint),
                join_relative(&code, &preparer.directory),
                metadata,
                output.clone(),
                temporary.clone(),
            );
            spec.args = native_args(context_path, None)?;
            spec.read_inputs = input_handles(&sources)?;
            (spec.stdout, spec.stderr) = (Some(stdout_file), Some(stderr_file));
            let prepared_sandbox = prepare_native(spec, cancel)?;
            cancelled(cancel)?;
            let (mut prepared_sandbox, mut child) = (Some(prepared_sandbox), None);
            start(&mut || {
                let spawned = spawn_prepared(
                    prepared_sandbox.take().context("the preparer starts once")?,
                    None,
                )?;
                let processes = spawned.processes()?;
                child = Some(spawned);
                Ok(processes)
            })?;
            child.context("the preparer was not started")?
        };
        let wait_res = wait_cancel(
            &mut child,
            cancel,
            &temporary.join("progress.json"),
            progress,
            prepare_time_limit(),
        );
        drop(child);
        stdout_log.finish();
        stderr_log.finish();
        if let Err(err) = wait_res {
            cancelled(cancel)?;
            return Err(game_failure(
                &format!("{err:#}"),
                &layout.logs,
                &["prepare-stderr.log", "prepare-stdout.log"],
            )
            .into());
        }
        // The preparer has exited: its SID keeps no right to write the
        // output, which is verified only after that.
        dodged_roles::sandbox::revoke_directory(&profile, &output)?;
    }
    cancelled(cancel)?;
    progress(PreparationProgress::stage(
        "verifying",
        "Проверяем целостность подготовленных файлов",
    ));
    drop(verify_tree(&output, outputs, cancel, Check::Whole)?);
    progress(PreparationProgress::stage(
        "committing",
        "Завершаем установку",
    ));
    write_json_new(
        &stage.path().join("ready.json"),
        &Ready {
            schema: 1,
            key: key.clone(),
        },
    )?;
    // Sibling rename exposes either a verified complete generation or nothing.
    if let Err(error) = fs::rename(stage.path(), &target) {
        if !target.try_exists()? {
            return Err(error.into());
        }
        verify_ready(&target, &key, outputs, cancel, Check::Whole)?;
    }
    cancelled(cancel)?;
    Ok(PreparedGame { key })
}

/// Verifies the installed release and its prepared data and starts the game
/// through `start`, as [`prepare_with_progress`] starts the preparer: only
/// the start itself is under `start`, never the checks before it.
#[allow(clippy::too_many_arguments)]
pub fn launch(
    paths: &Paths,
    identity: &GameIdentity,
    manifest_hash: &Hash,
    descriptor: &Package,
    bindings: &BTreeMap<String, SourceBinding>,
    deps: &[MountedDependency<'_>],
    release_id: u32,
    prepared_key: &str,
    connect: Option<&ConnectServer>,
    cancel: &AtomicBool,
    start: &mut dyn FnMut(&mut dyn FnMut() -> Result<JobProcesses>) -> Result<()>,
) -> Result<RunningNative> {
    authorize(identity, cancel)?;
    let descriptor = verified_package(paths, identity, manifest_hash, descriptor)?;
    let entrypoint = descriptor
        .game()
        .entrypoint
        .as_deref()
        .context("это пакет файлов, он не запускается напрямую")?;
    let expected_uses = descriptor.manifest.uses();
    ensure!(
        deps.len() == expected_uses.len(),
        "не все требуемые пакеты файлов установлены"
    );
    let declaration = read_declaration(paths, &descriptor)?;
    let sources = open_sources(
        declaration.as_ref(),
        bindings,
        cancel,
        originals::reopen_source_for_launch,
    )?;
    let key = preparation_key(identity, &descriptor, &sources)?;
    ensure!(
        key == prepared_key,
        "original inputs or preparation recipe changed; prepare again"
    );
    let layout = Layout::new(paths, identity)?;
    let code = layout
        .releases
        .join(hex::encode(manifest_hash))
        .join("files");
    let mut pins = verify_tree(&code, descriptor.files(), cancel, Check::Launch)?;
    pe::check_launch(&join_relative(&code, entrypoint))?;
    let mut dep_data_dirs = Vec::with_capacity(deps.len());
    let mut mounted_deps = Vec::with_capacity(deps.len());
    for (expected_key, dep) in expected_uses.iter().zip(deps) {
        cancelled(cancel)?;
        match dep {
            MountedDependency::Installed {
                identity: dep_identity,
                manifest_hash: dep_manifest_hash,
                descriptor: dep_descriptor,
            } => {
                let dep_key = dep_identity.game_key()?;
                ensure!(
                    dep_key == *expected_key,
                    "установленный пакет файлов не совпадает с манифестом"
                );
                ensure!(
                    dep_identity.network == identity.network
                        && dep_identity.store_root == identity.store_root,
                    "пакет файлов принадлежит другому магазину"
                );
                let dep_descriptor =
                    verified_package(paths, dep_identity, dep_manifest_hash, dep_descriptor)?;
                ensure!(
                    dep_descriptor.manifest.uses().is_empty(),
                    "вложенные зависимости не поддерживаются"
                );
                let dep_layout = Layout::new(paths, dep_identity)?;
                let dep_code = dep_layout
                    .releases
                    .join(hex::encode(dep_manifest_hash))
                    .join("files");
                pins.extend(verify_tree(
                    &dep_code,
                    dep_descriptor.files(),
                    cancel,
                    Check::Launch,
                )?);
                mounted_deps.push(context::MountedDep {
                    game_key: dodged_sdk_proto::ids::GameKey(dep_key),
                    dir: process_paths::directory(&dep_code)?,
                });
                dep_data_dirs.push(dep_code);
            }
            MountedDependency::LocalFolder { game_key, dir } => {
                ensure!(
                    game_key == expected_key,
                    "выбранная папка файлов не совпадает с манифестом"
                );
                ensure!(
                    dir.is_dir(),
                    "выбранная папка файлов недоступна: {}",
                    dir.display()
                );
                let canonical = fs::canonicalize(dir).with_context(|| {
                    format!("не удалось открыть выбранную папку файлов {}", dir.display())
                })?;
                ensure!(
                    canonical.is_dir(),
                    "указанный путь не является папкой: {}",
                    canonical.display()
                );
                mounted_deps.push(context::MountedDep {
                    game_key: dodged_sdk_proto::ids::GameKey(*game_key),
                    dir: process_paths::directory(&canonical)?,
                });
                dep_data_dirs.push(canonical);
            }
        }
    }
    let prepared = layout.prepared.join(&key);
    pins.extend(verify_ready(
        &prepared,
        &key,
        declaration
            .as_ref()
            .map(|d| d.outputs.as_slice())
            .unwrap_or(&[]),
        cancel,
        Check::Launch,
    )?);
    let saves = paths.saves.join(&layout.key);
    ensure_dir(&saves)?;
    let temporary = saves.join("temp");
    // Temp is emptied before every launch: nothing a previous run left there,
    // a hard link, a junction or a file in its place included, can refuse
    // this one. A link is removed, never followed.
    spawn::remove_left(&temporary).with_context(|| {
        format!(
            "Не удалось очистить временную папку игры {}",
            temporary.display()
        )
    })?;
    ensure_dir(&temporary)?;
    let saves = fs::canonicalize(&saves)?;
    let temporary = fs::canonicalize(&temporary)?;
    let logs = layout.logs.join("game");
    spawn::remove_left(&logs).with_context(|| {
        format!(
            "Не удалось очистить папку журналов игры {}",
            logs.display()
        )
    })?;
    ensure_dir(&logs)?;
    let logs = fs::canonicalize(logs)?;
    let (stdout, stdout_log) = child_log(&layout.logs.join("game-stdout.log"))?;
    let (stderr, stderr_log) = child_log(&layout.logs.join("game-stderr.log"))?;
    // Main's reasons for the SDK errors of this launch; the game cannot write here.
    let sdk_journal = fresh_log(&layout.logs.join("game-sdk.log"))?;
    // Unity GUI players write their own log instead of standard output. This
    // fixed engine argument points only at this game's writable log directory.
    let player_log_path = logs.join("Player.log");
    drop(fresh_log(&player_log_path)?);
    let player_log = descriptor
        .files()
        .iter()
        .any(|file| path_key(&file.path) == path_key("UnityPlayer.dll"))
        .then_some(player_log_path);
    let context = layout.work_dir("launch-")?;
    // No key or profile file goes to the game: it asks main over this channel.
    let (channel, sdk) = sdk_channel()?;
    let context_path = context.path().join("context.json");
    let (prepared_dir, save_dir) = (
        process_paths::directory(&prepared.join("data"))?,
        process_paths::directory(&saves)?,
    );
    // Exactly the flags of the manifest (protocol §7.1); main asked the
    // player's consent before this launch.
    let permissions = descriptor.manifest.permissions;
    let launch_context = context::LaunchContext {
        schema: context::SCHEMA,
        game: context::Game {
            network: identity.network_id()?,
            game_key: dodged_sdk_proto::ids::GameKey(identity.game_key()?),
            release_id,
            manifest_hash: hex::encode(manifest_hash),
        },
        permissions,
        inputs: input_context(&sources),
        deps: mounted_deps,
        prepared_dir: Some(prepared_dir),
        save_dir,
        sdk,
        connect: connect.map(|server| context::Connect {
            address: server.address.to_string(),
            fingerprint: hex::encode(server.fingerprint),
        }),
    };
    write_json_new(&context_path, &launch_context)?;
    cancelled(cancel)?;
    let child = {
        // Verification and ACLs keep canonical paths. Engines normalize
        // slashes and often cannot load resources through verbatim/long
        // executable paths: the process itself gets ordinary ones.
        let mut data_dirs = vec![prepared.join("data"), context.path().to_owned()];
        data_dirs.extend(dep_data_dirs);
        let mut spec = SandboxSpec::game(
            &profile_name(NATIVE, &layout.key),
            process_paths::file(&join_relative(&code, entrypoint))?,
            code.clone(),
            data_dirs,
            vec![saves, logs.clone()],
            temporary,
            permissions,
        );
        spec.working_directory = process_paths::directory(&code)?;
        spec.args = native_args(process_paths::file(&context_path)?, player_log)?;
        spec.read_inputs = input_handles(&sources)?;
        (spec.stdout, spec.stderr) = (Some(stdout), Some(stderr));
        let prepared_sandbox = prepare_native(spec, cancel)?;
        cancelled(cancel)?;
        let (mut prepared_sandbox, mut child) = (Some(prepared_sandbox), None);
        start(&mut || {
            let prepared_sandbox = prepared_sandbox.take().context("the game starts once")?;
            let spawned = spawn_prepared(prepared_sandbox, Some(&channel))?;
            let processes = spawned.processes()?;
            child = Some(spawned);
            Ok(processes)
        })?;
        child.context("the game was not started")?
    };
    Ok(RunningNative {
        child,
        sdk: Some(sdk_ends(channel, sdk_journal)),
        _sources: sources,
        _pins: pins,
        _context: context,
        logs: layout.logs,
        output: [stdout_log, stderr_log],
    })
}

fn join_relative(base: &Path, relative: &str) -> PathBuf {
    relative
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .fold(base.to_path_buf(), |path, part| path.join(part))
}

/// The folder of one game's generations; `key` is [`GameIdentity::key`]:
/// `<library>\common\<game folder>` of a game installed with the library
/// layout, else `local-games\<key>` of the data folder.
fn game_root(paths: &Paths, key: &str) -> PathBuf {
    match paths.game_folders.get(key) {
        Some(folder) => folder.clone(),
        None => paths.app_data.join("local-games").join(key),
    }
}

/// The temporary folders of `work/`, by their prefix: [`Layout::work_dir`]
/// makes only these, and `prune` removes only these, whatever a crash left.
const WORK_PREFIXES: [&str; 5] = ["prepare-", "context-", "launch-", "release-", "entry-"];

struct Layout {
    /// [`GameIdentity::key`]: the name of the game's folders and profiles.
    key: String,
    releases: PathBuf,
    prepared: PathBuf,
    work: PathBuf,
    logs: PathBuf,
}
impl Layout {
    fn new(paths: &Paths, identity: &GameIdentity) -> Result<Self> {
        ensure!(
            paths.app_data.is_absolute()
                && paths.library.is_absolute()
                && paths.saves.is_absolute(),
            "native paths must be absolute"
        );
        let key = identity.key()?;
        let root = game_root(paths, &key);
        // For library games under `<lib>/common/<Game>`, keep mutable/private
        // runtime dirs (`prepared`, `work`, `logs`) outside `common/` so the
        // network role's read-only ACL on `common/` sees only immutable game
        // releases.
        let runtime = paths.game_runtime_root(&key).unwrap_or_else(|| root.clone());
        let releases = root.join("releases");
        let [prepared, work, logs] = ["prepared", "work", "logs"].map(|name| runtime.join(name));
        for path in [&releases, &prepared, &work, &logs] {
            ensure_dir(path)?;
        }
        Ok(Self {
            key,
            releases: fs::canonicalize(&releases)?,
            prepared: fs::canonicalize(&prepared)?,
            work: fs::canonicalize(&work)?,
            logs: fs::canonicalize(&logs)?,
        })
    }
    /// A new temporary folder in `work/`, removed when it drops.
    fn work_dir(&self, prefix: &str) -> Result<tempfile::TempDir> {
        ensure!(
            WORK_PREFIXES.contains(&prefix),
            "unlisted work folder {prefix}"
        );
        Ok(tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(&self.work)?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    schema: u32,
    key: String,
}

/// The native profile: a canonical identity on Windows x64. Whether this
/// record may run at all is main's decision (see the module comment).
fn authorize(identity: &GameIdentity, cancel: &AtomicBool) -> Result<()> {
    cancelled(cancel)?;
    identity.validate()?;
    ensure!(
        cfg!(target_arch = "x86_64"),
        "native profile requires Windows x64"
    );
    Ok(())
}
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "game operation cancelled");
    Ok(())
}

/// The installed release again from the library, and its record (§4).
fn verified_package(
    paths: &Paths,
    identity: &GameIdentity,
    hash: &Hash,
    package: &Package,
) -> Result<Package> {
    let verified = read_package(&paths.pack_dirs(), hash)?;
    ensure!(
        &verified == package,
        "descriptor differs from verified release"
    );
    verified.manifest.check_record(&identity.game_key()?)?;
    Ok(verified)
}
/// Exactly `object.size` bytes of a sealed object; its reader checks the hash.
fn read_object(path: &Path, object: &ObjectRef, max: u64) -> Result<Vec<u8>> {
    ensure!(object.size <= max, "descriptor object is too large");
    let file = open_read(path)?;
    ensure!(
        file.metadata()?.len() == object.size,
        "descriptor object size mismatch"
    );
    let mut bytes = Vec::with_capacity(object.size as usize);
    file.take(object.size + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == object.size,
        "descriptor object size changed while reading"
    );
    Ok(bytes)
}
/// The selected sources of the declaration, each reopened by `reopen`: the
/// full check before a preparation, the launch check before a launch.
fn open_sources(
    declaration: Option<&OriginalAssets>,
    bindings: &BTreeMap<String, SourceBinding>,
    cancel: &AtomicBool,
    reopen: fn(&AssetSource, &SourceBinding, &AtomicBool) -> Result<ValidatedSource>,
) -> Result<Vec<ValidatedSource>> {
    let mut sources = Vec::new();
    if let Some(declaration) = declaration {
        for source in &declaration.sources {
            cancelled(cancel)?;
            let binding = bindings
                .get(&source.id)
                .with_context(|| format!("original source {} has not been selected", source.id))?;
            sources.push(reopen(source, binding, cancel)?);
        }
    }
    Ok(sources)
}
fn preparation_key(
    identity: &GameIdentity,
    descriptor: &Package,
    sources: &[ValidatedSource],
) -> Result<String> {
    let recipe = descriptor.game().prepare.as_ref().map(|prepare| {
        let prefix = format!("{}/", path_key(&prepare.directory));
        let files: Vec<_> = descriptor
            .files()
            .iter()
            .filter(|file| path_key(&file.path).starts_with(&prefix))
            .collect();
        (prepare, files)
    });
    let fingerprints: Vec<_> = sources
        .iter()
        .map(|source| {
            (
                &source.binding.source_id,
                &source.binding.variant,
                &source.binding.fingerprint,
            )
        })
        .collect();
    Ok(blake3::hash(&serde_json::to_vec(&(
        1u32,
        identity,
        recipe,
        descriptor
            .game()
            .original_assets
            .map(|o| hex::encode(o.blake3)),
        fingerprints,
    ))?)
    .to_hex()
    .to_string())
}
fn input_context(sources: &[ValidatedSource]) -> Vec<context::Input> {
    sources
        .iter()
        .flat_map(|s| &s.inputs)
        .enumerate()
        .map(|(index, input)| context::Input {
            index: index as u32,
            source_id: input.source_id.clone(),
            path: input.path.clone(),
            size: input.size,
            blake3: hex::encode(input.blake3),
        })
        .collect()
}
fn input_handles(sources: &[ValidatedSource]) -> Result<Vec<File>> {
    sources
        .iter()
        .flat_map(|s| &s.inputs)
        .map(|input| input.file.try_clone().map_err(Into::into))
        .collect()
}

fn validate_ancestors(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "managed native path must be absolute");
    for ancestor in path.ancestors() {
        reject_link(ancestor)?;
    }
    Ok(())
}
fn open_read(path: &Path) -> Result<File> {
    validate_ancestors(path)?;
    open_read_mode(path, false)
}
fn open_read_mode(path: &Path, allow_replace: bool) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    };

    let mut options = OpenOptions::new();
    options.read(true);
    options.share_mode(FILE_SHARE_READ | if allow_replace { FILE_SHARE_DELETE } else { 0 });
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options
        .open(path)
        .with_context(|| format!("open managed native file {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "managed native object is not a file"
    );
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    ensure!(
        unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0,
        "cannot inspect native file handle"
    );
    ensure!(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 && info.nNumberOfLinks == 1,
        "managed native file is a reparse point or hard link: {} (attrs={:#x}, links={})",
        path.display(),
        info.dwFileAttributes,
        info.nNumberOfLinks
    );
    Ok(file)
}
fn write_json_new(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let mut output = OpenOptions::new().create_new(true).write(true).open(path)?;
    output.write_all(&bytes)?;
    output.sync_all()?;
    Ok(())
}
#[cfg(test)]
thread_local! {
    static TEST_PREPARE_LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}
fn prepare_time_limit() -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_PREPARE_LIMIT.with(std::cell::Cell::get) {
        return limit;
    }
    PREPARE_TIME_LIMIT
}

#[cfg(test)]
mod tests;
