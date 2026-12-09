//! The support file, embedded in the build: the launcher's own record and
//! the developer's keys (the rule — [`super::offer::offer`], policy §2) of
//! the build's one network. The product reads `config/support.json` (mainnet);
//! the tests and a developer's testnet build read `config/support-testnet.json`,
//! set again after a new deployment (`docs/testnet-state.md`).

use crate::ton_reads::TESTNET;
use dodged_package::{Hash, PackageFile};
use dodged_sdk_proto::ids::GameKey;
use serde::Deserialize;
use std::sync::OnceLock;
use tonlib_core::TonAddress;

/// The path of the file of this build in the sources of a version
/// (`tools/export_launcher_source.py`).
pub(super) const PATH: &str = crate::sources::flags::LAUNCHER_SUPPORT_PATH;
/// The file of this build.
pub(super) const BYTES: &[u8] = if TESTNET {
    include_bytes!("../../../config/support-testnet.json")
} else {
    include_bytes!("../../../config/support.json")
};

/// The embedded developer keys of the launcher's own record: a release of the
/// own record is offered only while its current publisher and guardian match
/// these keys and its sources keep this build's support file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Developer {
    pub publisher: TonAddress,
    pub guardian: TonAddress,
}

/// What the file says.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct SupportFile {
    /// The launcher's own record: the updater offers only its releases.
    pub own: Option<GameKey>,
    /// The canonical publisher and guardian keys of the own record.
    pub developer: Option<Developer>,
}

/// The file as it lies; a value not yet known is `null` (mainnet until its
/// deployment).
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct File {
    own_record: Option<String>,
    developer: Option<DeveloperOnDisk>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeveloperOnDisk {
    publisher: String,
    guardian: String,
}

/// The file of this build, read once; a file that does not read gives
/// nothing: no own record, no developer keys.
fn parsed() -> &'static SupportFile {
    static PARSED: OnceLock<SupportFile> = OnceLock::new();
    PARSED.get_or_init(|| parse(BYTES).unwrap_or_default())
}

/// The own record and developer keys of `bytes`.
pub(super) fn parse(bytes: &[u8]) -> anyhow::Result<SupportFile> {
    let file: File = serde_json::from_slice(bytes)?;
    let own = match file.own_record {
        Some(hex) => Some(GameKey::from_hex(&hex).ok_or_else(|| anyhow::anyhow!("ownRecord"))?),
        None => None,
    };
    let developer = match file.developer {
        Some(d) => Some(Developer {
            publisher: TonAddress::from_hex_str(&d.publisher)?,
            guardian: TonAddress::from_hex_str(&d.guardian)?,
        }),
        None => None,
    };
    anyhow::ensure!(
        own.is_some() || developer.is_none(),
        "support without an own record"
    );
    Ok(SupportFile { own, developer })
}

/// The GameKey of this build's own launcher record.
pub(crate) fn record() -> Option<GameKey> {
    parsed().own
}

/// The one sentence of a build that may not start (`main`): its family or
/// its support file is not ready — mainnet before its deployment.
pub const NOT_READY: &str = "Эта сборка DODGED не готова к запуску: в ней ещё нет записи лаунчера и ключей разработчика. Скачайте выпущенную версию DODGED.";

/// A build starts only when its support file `bytes` reads and names the
/// launcher's own record and developer keys: until the deployment of mainnet
/// fills `config/support.json`, the product refuses to start.
pub fn ensure_production_ready_for(bytes: &[u8]) -> anyhow::Result<()> {
    let file = parse(bytes)?;
    anyhow::ensure!(
        file.own.is_some() && file.developer.is_some(),
        NOT_READY
    );
    Ok(())
}

pub fn ensure_production_ready() -> anyhow::Result<()> {
    ensure_production_ready_for(BYTES)
}

/// The canonical developer keys of this build.
pub(super) fn developer() -> Option<Developer> {
    parsed().developer.clone()
}

/// BLAKE3 of the file of this build.
pub(super) fn digest() -> Hash {
    *blake3::hash(BYTES).as_bytes()
}

/// The source listing of a version holds the support file of this build,
/// by BLAKE3: a release cannot silently change the own record or its keys.
pub(super) fn same_file(files: &[PackageFile]) -> bool {
    let digest = digest();
    files.iter().any(|f| f.path == PATH && f.blake3 == digest)
}
