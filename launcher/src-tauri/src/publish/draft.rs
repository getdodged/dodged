//! The draft on disk: a chosen folder packed into `content.json` and
//! `manifest.json`, bound to its record and staged into the role's store; or
//! a curator's list, a draft without a folder (`list`).
//! The pictures of the page lie in the draft, in `images/`
//! under their hashes: what the window made of the chosen pictures.
//! A game is packed in blocks (`blocks/1`): its packs lie in `packs/` of the
//! draft until the release is seeded, then in the role's store.
//! Nothing here signs or reads TON.

use crate::catalog::Picture;
use anyhow::{ensure, Context, Result};
use dodged_net::package::{
    author_blocks, author_content, author_game_sources, launcher_sources, Authored, Previous,
};
use dodged_package::{
    Content, Hash, Manifest, ObjectRef, Product, SystemRequirements, BYOA, DEPS, NATIVE_WINDOWS_X64,
};
use dodged_sdk_proto::ids::GameKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The page and launch fields the developer fills in; `dodged.json` of
/// the folder (BYOA: `prepare`, `page.attribution`, genres…) gives the rest.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageForm {
    pub title: String,
    pub entrypoint: String,
    #[serde(default)]
    pub summary: String,
    /// The categories the developer ticked: they are the genres of the page
    /// (`page.genres`, protocol §4). Empty — `dodged.json` decides.
    #[serde(default)]
    pub genres: Vec<String>,
    /// Mandatory seeding (`payload.requireSeeding`): players must keep sharing
    /// on (or hold VIP) to download and run this release.
    #[serde(default)]
    pub require_seeding: bool,
    /// Optional system requirements (`page.requirements`, protocol §4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<SystemRequirements>,
}

/// The drafts a packing, a registering, a publishing or a forgetting works
/// on now: a second one of the same draft is refused while the first runs
/// (the page can be left and opened again meanwhile) — a second `Register`
/// would be a second record and a second deposit.
static BUSY: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Draft `id` taken by one step until this drops.
pub(super) struct Busy(String);

pub(super) fn busy(id: &str) -> Result<Busy> {
    let mut drafts = BUSY.lock().unwrap_or_else(|lock| lock.into_inner());
    ensure!(
        drafts.insert(id.to_owned()),
        "Игра ещё упаковывается или публикуется: дождитесь конца."
    );
    Ok(Busy(id.to_owned()))
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut drafts = BUSY.lock().unwrap_or_else(|lock| lock.into_inner());
        drafts.remove(&self.0);
    }
}

/// The two files the wizard takes from the top of the game folder by their
/// fixed names when they lie there: more fields of the manifest and the
/// declaration of originals. Both stay files of the game as well.
pub(super) const EXTRA: &str = "dodged.json";
pub(super) const ORIGINALS: &str = "original-assets.json";

/// The file `name` at the top of `folder`, if it lies there.
pub(super) fn found(folder: &Path, name: &str) -> Option<PathBuf> {
    let path = folder.join(name);
    path.is_file().then_some(path)
}

/// The pictures of the page as the form holds them, in the formats of Steam:
/// the cover (Library Capsule), the header (Header Capsule), the hero
/// (Library Hero) and at most [`crate::catalog::PAGE_SCREENSHOTS`]
/// screenshots, each a file of the draft.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageImages {
    pub cover: Option<ObjectRef>,
    #[serde(default)]
    pub header: Option<ObjectRef>,
    #[serde(default)]
    pub hero: Option<ObjectRef>,
    pub screenshots: Vec<ObjectRef>,
}

impl PageImages {
    fn all(&self) -> impl Iterator<Item = &ObjectRef> {
        let one = [&self.cover, &self.header, &self.hero];
        one.into_iter().flatten().chain(&self.screenshots)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.cover.is_none()
            && self.header.is_none()
            && self.hero.is_none()
            && self.screenshots.is_empty()
    }
}

/// Which parts of the previous release of this record to copy into the draft.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum ReuseScope {
    All,
    Info,
    Images,
    Requirements,
}

/// Metadata and image references of the record's previous release on this PC.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PreviousRelease {
    pub(super) page: PageForm,
    pub(super) images: PageImages,
    pub(super) source_draft: Option<String>,
    pub(super) has_images: bool,
}

/// One change of the pictures of the form. A picture comes from the window
/// in base64: the window opened the chosen file, made it smaller and encoded
/// it anew, so the file itself and its metadata never get here.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ImageChange {
    Cover { image: String },
    Header { image: String },
    Hero { image: String },
    Screenshot { image: String },
    Remove { blake3: String },
}

/// What the packer found, and the template the root is written from.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Packed {
    pub(super) files: usize,
    pub(super) packs: usize,
    pub(super) bytes: u64,
    /// Bytes of the packs of a game; 0 — whole files as they are (a launcher).
    #[serde(default)]
    pub(super) stored: u64,
    /// Blocks of a game this packing compressed, and blocks it took as they
    /// lay in the packs of the packing before.
    #[serde(default)]
    pub(super) compressed: usize,
    #[serde(default)]
    pub(super) reused: usize,
    /// Packs newly written to disk by this packing (0 when all packs were reused).
    #[serde(default)]
    pub(super) written_packs: usize,
    /// Network objects with the root: content, declaration, packs, loose files.
    pub(super) objects: usize,
    pub(super) longest_path: usize,
    pub(super) content: ObjectRef,
    pub(super) template: Value,
    /// The products the declaration of originals requires, as shown.
    #[serde(default)]
    pub(super) originals: Vec<String>,
    /// `source.json` of the sources, its number of files and their bytes.
    #[serde(default)]
    pub(super) source: Option<ObjectRef>,
    #[serde(default)]
    pub(super) source_files: Option<usize>,
    #[serde(default)]
    pub(super) source_bytes: u64,
    /// Binary files of a game's sources folder: never sources.
    #[serde(default)]
    pub(super) binary_files: usize,
    #[serde(default)]
    pub(super) binary_bytes: u64,
}

/// A `Register` the wizard prepared: the new record is the first one from
/// `from` whose terms are these.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Registering {
    pub(super) from: u64,
    pub(super) publisher: String,
    pub(super) guardian: String,
    pub(super) payout: String,
    pub(super) price: String,
    /// micro-USD₮.
    #[serde(default)]
    pub(super) price_usd: String,
    pub(super) invoice_key: String,
    /// When its message left the launcher (sent by the wallet or given as a
    /// link), Unix seconds; none — the window was closed, nothing left.
    #[serde(default)]
    pub(super) sent_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Draft {
    pub(super) folder: PathBuf,
    /// The folder of the sources, if the release has them: a game's
    /// project, or a launcher's export (it holds the launcher's recipe).
    #[serde(default)]
    pub(super) source: Option<PathBuf>,
    #[serde(default)]
    pub(super) page: Option<PageForm>,
    #[serde(default)]
    pub(super) images: PageImages,
    #[serde(default)]
    pub(super) packed: Option<Packed>,
    #[serde(default)]
    pub(super) registering: Option<Registering>,
    #[serde(default)]
    pub(super) game_key: Option<GameKey>,
    /// `manifestHash` of `manifest.json` with the GameKey.
    #[serde(default)]
    pub(super) manifest: Option<String>,
    /// The manifest whose objects were put into the role's store.
    #[serde(default)]
    pub(super) staged: Option<String>,
    /// Added library folder holding `packs/` of this draft (`<library>/publish/<id>/packs`),
    /// so large games never pack onto `C:`; `None` keeps `packs/` inside the draft folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) packs_library: Option<PathBuf>,
    /// Approximate byte size of `folder` when opened (updated from `packed.bytes`),
    /// shown as a storage hint when filling system requirements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) folder_bytes: Option<u64>,
    /// A curator's list: the draft has no folder, its form is the list
    /// (`list`).
    #[serde(default)]
    pub(super) list: Option<super::list::ListDraft>,
}

pub(super) fn packs_dir(dir: &Path, id: &str, library: Option<&Path>) -> PathBuf {
    match library {
        Some(lib) => lib.join("publish").join(id).join("packs"),
        None => dir.join("packs"),
    }
}

/// `<app data>/publish`.
pub(super) fn drafts_root() -> Result<PathBuf> {
    Ok(dodged_core::Paths::discover()?.app_data.join("publish"))
}

/// A draft is named by its folder.
pub(super) fn draft_id(folder: &Path) -> String {
    let path = folder.to_string_lossy().to_lowercase();
    hex::encode(&blake3::hash(path.as_bytes()).as_bytes()[..8])
}

pub(super) fn draft_dir(root: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "неизвестный черновик публикации"
    );
    Ok(root.join(id))
}

pub(super) fn load(root: &Path, id: &str) -> Result<Draft> {
    let path = draft_dir(root, id)?.join("draft.json");
    let bytes = std::fs::read(&path).context("черновик публикации не найден")?;
    // `open_folder` starts a new draft over a damaged one: its copy is kept.
    serde_json::from_slice(&bytes)
        .inspect_err(|error| dodged_core::keep_bad(&path, error))
        .context("черновик публикации повреждён")
}

/// Writes `draft` as draft `id`: a new draft, or a fixture of a test. A
/// step that changes a kept draft goes through [`update`].
pub(super) fn save(root: &Path, id: &str, draft: &Draft) -> Result<()> {
    let dir = draft_dir(root, id)?;
    std::fs::create_dir_all(&dir)?;
    dodged_core::atomic_json(&dir.join("draft.json"), draft)
}

/// One change of the kept draft `id`: read, changed and written as one step
/// (`dodged_core::update_json`), so two steps at once — a picture added
/// while the folder is packed — never lose each other's change. A `change`
/// that fails writes nothing.
pub(super) fn update<T>(
    root: &Path,
    id: &str,
    change: impl FnOnce(&mut Draft) -> Result<T>,
) -> Result<T> {
    // A missing or damaged draft is an error here, not an empty draft.
    load(root, id)?;
    dodged_core::update_json(&draft_dir(root, id)?.join("draft.json"), change)
}

/// Every kept draft under `root` with its id, in the order of the ids: the
/// one walk of the drafts folder. What is not a draft is passed over.
pub(super) fn all(root: &Path) -> Vec<(String, Draft)> {
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    let mut ids: Vec<String> = entries
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    let drafts = ids.into_iter().filter_map(|id| {
        let draft = load(root, &id).ok()?;
        Some((id, draft))
    });
    drafts.collect()
}

/// Forgets draft `id`: its folder under `root` and any packs kept in an added
/// library; the game folder stays.
pub(super) fn forget(root: &Path, id: &str) -> Result<()> {
    let dir = draft_dir(root, id)?;
    if let Ok(draft) = load(root, id) {
        if let Some(lib) = draft.packs_library {
            let external = lib.join("publish").join(id);
            if external.exists() {
                let _ = std::fs::remove_dir_all(&external);
            }
        }
    }
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

/// The release of `draft` is a launcher's: its sources hold the launcher's
/// recipe (policy §9). Nobody marks it.
pub(super) fn launcher(draft: &Draft) -> bool {
    draft.source.as_deref().is_some_and(launcher_sources)
}

/// The title (through the text filter, policy §6) and cover of a game draft
/// bound to `game`: fallback when sealing a curator list before the showcase
/// has fetched the developer's own freshly published game from TON/P2P.
/// Across multiple drafts for `game`, prefers the most recently modified staged
/// draft and reads its committed `manifest.json` (which includes `dodged.json`
/// fields) before falling back to uncommitted form fields.
pub(super) fn own_pick_card(root: &Path, game: GameKey) -> (String, Option<ObjectRef>) {
    let mut best: Option<((bool, bool, Option<std::time::SystemTime>), String, Draft)> = None;
    for (id, draft) in all(root) {
        if draft.list.is_some() || launcher(&draft) || draft.game_key != Some(game) {
            continue;
        }
        let staged = draft.staged.is_some() && draft.staged == draft.manifest;
        let dir = draft_dir(root, &id).ok();
        let manifest_path = dir.as_ref().map(|d| d.join("manifest.json"));
        let has_manifest = manifest_path.as_ref().is_some_and(|p| p.is_file());
        let mtime = manifest_path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok()?.modified().ok())
            .or_else(|| {
                dir.as_ref()
                    .and_then(|d| std::fs::metadata(d.join("draft.json")).ok()?.modified().ok())
            });
        let rank = (staged, has_manifest, mtime);
        if best.as_ref().is_none_or(|(prev, _, _)| rank > *prev) {
            best = Some((rank, id, draft));
        }
    }
    let Some((_, id, draft)) = best else {
        return (String::new(), None);
    };
    if let Ok(dir) = draft_dir(root, &id) {
        let path = dir.join("manifest.json");
        if let Ok(bytes) = read_json(&path, dodged_package::MAX_MANIFEST_BYTES) {
            if let Ok(manifest) = dodged_package::Manifest::decode(&bytes) {
                if manifest.kind == dodged_package::Kind::Game
                    && manifest.check_record(&game.0).is_ok()
                {
                    let page = &manifest.page;
                    let title = crate::catalog::text_shown(&page.title, &page.summary, &page.genres)
                        .map(|text| text.title)
                        .unwrap_or_default();
                    return (title, page.cover);
                }
            }
        }
    }
    let title = draft
        .page
        .as_ref()
        .and_then(|page| crate::catalog::text_shown(&page.title, &page.summary, &page.genres))
        .map(|text| text.title)
        .unwrap_or_default();
    (title, draft.images.cover)
}

/// Verified bytes of a cover image kept in a local game draft's `images/`
/// folder (fallback when the cover is not yet in any PackStore).
pub(super) fn draft_image_bytes(root: &Path, hash: &Hash, size: u64) -> Option<Vec<u8>> {
    if size == 0 || size > dodged_package::MAX_IMAGE_BYTES {
        return None;
    }
    for (id, draft) in all(root) {
        if draft.list.is_some() {
            continue;
        }
        let matches = draft
            .images
            .cover
            .is_some_and(|c| c.blake3 == *hash && c.size == size);
        if !matches {
            continue;
        }
        let Ok(path) = image_path(root, &id, hash) else {
            continue;
        };
        let Ok(bytes) = read_json(&path, size) else {
            continue;
        };
        if bytes.len() as u64 == size && blake3::hash(&bytes).as_bytes() == hash {
            return Some(bytes);
        }
    }
    None
}

/// The release a first release of `draft` is a fork of: the base of its
/// sources folder when that is a working folder (`.dodged/folder.json`,
/// written by «Скачать в папку…»). Derived, never typed.
pub(super) fn fork_base(draft: &Draft) -> Option<Hash> {
    let folder = crate::sources::folder::Folder::read(draft.source.as_deref()?).ok()?;
    folder.base().ok()
}

/// The working folder of record `game` as the sources of `draft`, a game's
/// draft of that record: «Мои изменения» show what its next release
/// carries. The window names the record, never a path.
pub(super) fn working_source(draft: &Draft, game: GameKey) -> Result<PathBuf> {
    ensure!(
        draft.game_key == Some(game) && !launcher(draft),
        "черновик не этой игры"
    );
    let state = dodged_core::Paths::state_dir()?;
    let (folder, _) = crate::sources::folder::working(&state, game).context("рабочей папки нет")?;
    Ok(folder)
}

/// The sources folder of draft `id`: `folder`, or none. What was packed is
/// packed again with it.
pub(super) fn set_source(root: &Path, id: &str, folder: Option<&Path>) -> Result<Draft> {
    let folder = folder
        .map(|folder| folder.canonicalize().context("папка исходников недоступна"))
        .transpose()?;
    if let Some(folder) = &folder {
        ensure!(folder.is_dir(), "выберите папку исходников");
    }
    update(root, id, |draft| {
        draft.source = folder;
        draft.packed = None;
        draft.manifest = None;
        draft.staged = None;
        Ok(draft.clone())
    })
}

/// Fast metadata-only sum of file sizes in `folder` (bounded by entry count
/// so opening huge trees stays instant).
fn measure_folder(folder: &Path) -> Option<u64> {
    const LIMIT: usize = 50_000;
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > LIMIT {
                return Some(total);
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    Some(total)
}

/// The draft of `folder`, a new one or the one kept from before.
pub(super) fn open_folder(root: &Path, folder: &Path) -> Result<(String, Draft)> {
    let folder = folder.canonicalize().context("папка игры недоступна")?;
    ensure!(folder.is_dir(), "выберите папку игры");
    let id = draft_id(&folder);
    let mut draft = load(root, &id).unwrap_or_else(|_| Draft {
        folder: folder.clone(),
        ..Draft::default()
    });
    draft.folder_bytes = measure_folder(&folder);
    save(root, &id, &draft)?;
    Ok((id, draft))
}

/// Where picture `blake3` of draft `id` lies.
fn image_path(root: &Path, id: &str, blake3: &Hash) -> Result<PathBuf> {
    Ok(draft_dir(root, id)?
        .join("images")
        .join(hex::encode(blake3)))
}

/// Changes the pictures of draft `id` and returns them. A new picture is
/// written under its hash before the draft names it; a removed one leaves
/// the folder once nothing names it. The next packing writes them into the
/// root.
pub(super) fn change_images(root: &Path, id: &str, change: ImageChange) -> Result<PageImages> {
    let keep = |bytes: &[u8]| -> Result<ObjectRef> {
        let object = reference(bytes);
        let path = image_path(root, id, &object.blake3)?;
        std::fs::create_dir_all(path.parent().context("папка картинок")?)?;
        dodged_package::replace_file(&path, bytes)?;
        Ok(object)
    };
    let received = |kind: Picture, image: &str| kind.received(image).map_err(anyhow::Error::msg);
    let (before, images) = update(root, id, |draft| {
        ensure!(
            draft.list.is_none(),
            "у списка куратора нет картинок страницы"
        );
        let before = draft.images.clone();
        match change {
            ImageChange::Cover { image } => {
                draft.images.cover = Some(keep(&received(Picture::Cover, &image)?)?);
            }
            ImageChange::Header { image } => {
                draft.images.header = Some(keep(&received(Picture::Header, &image)?)?);
            }
            ImageChange::Hero { image } => {
                draft.images.hero = Some(keep(&received(Picture::Hero, &image)?)?);
            }
            ImageChange::Screenshot { image } => {
                let limit = crate::catalog::PAGE_SCREENSHOTS;
                ensure!(
                    draft.images.screenshots.len() < limit,
                    "Скриншотов — не больше {limit}: уберите один, чтобы добавить другой."
                );
                let shot = keep(&received(Picture::Screenshot, &image)?)?;
                if !draft.images.screenshots.contains(&shot) {
                    draft.images.screenshots.push(shot);
                }
            }
            ImageChange::Remove { blake3 } => {
                let named = |image: &ObjectRef| hex::encode(image.blake3) == blake3;
                let images = &mut draft.images;
                for one in [&mut images.cover, &mut images.header, &mut images.hero] {
                    *one = one.filter(|image| !named(image));
                }
                draft.images.screenshots.retain(|shot| !named(shot));
            }
        }
        Ok((before, draft.images.clone()))
    })?;
    for gone in before
        .all()
        .filter(|old| images.all().all(|kept| kept.blake3 != old.blake3))
    {
        let _ = std::fs::remove_file(image_path(root, id, &gone.blake3)?);
    }
    Ok(images)
}

/// Picture `blake3` of draft `id` as the form shows it: a `data:` URL of
/// its type. Only a picture the draft names is read.
pub(super) fn image_url(root: &Path, id: &str, blake3: &str) -> Result<String> {
    let draft = load(root, id)?;
    let image = draft
        .images
        .all()
        .find(|image| hex::encode(image.blake3) == blake3);
    let image = image.context("в черновике нет такой картинки")?;
    let bytes = read_json(&image_path(root, id, &image.blake3)?, image.size)?;
    crate::catalog::data_url(&bytes).context("файл картинки черновика повреждён")
}

pub(super) fn read_json(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let size = std::fs::metadata(path)?.len();
    ensure!(size <= limit, "{} больше {limit} байт", path.display());
    Ok(std::fs::read(path)?)
}

/// The one set of permissions the wizard writes to every game: internet,
/// no local network, no clipboard.
fn permissions() -> Value {
    json!({"internet": true, "lan": false, "clipboard": false})
}

/// True when `dodged.json` declares a `deps/1` data-only file package
/// (`requires` contains `deps/1` without `native-windows-x64/1` and no
/// `payload.uses`).
pub(super) fn is_data_only_extra(base: Option<&Value>) -> bool {
    let Some(obj) = base.and_then(Value::as_object) else {
        return false;
    };
    let Some(reqs) = obj.get("requires").and_then(Value::as_array) else {
        return false;
    };
    let has_deps = reqs.iter().any(|r| r == DEPS);
    let has_native = reqs.iter().any(|r| r == NATIVE_WINDOWS_X64);
    let has_uses = obj
        .get("payload")
        .and_then(|p| p.get("uses"))
        .and_then(Value::as_array)
        .is_some_and(|u| !u.is_empty());
    has_deps && !has_native && !has_uses
}

/// The template of the root: `dodged.json` of the folder (if any) with
/// the form on top, the wizard's permissions, `release` as the version (a
/// launcher's EXE gives its own, `pack_folder`) and,
/// with a declaration of originals, its reference and `byoa/1` (protocol §4:
/// they go together). The packer adds `format`, `gameKey` and
/// `payload.content`.
pub(super) fn template(
    base: Option<Value>,
    page: &PageForm,
    release: u32,
    assets: Option<&[u8]>,
) -> Result<Value> {
    let data_only = is_data_only_extra(base.as_ref()) && page.entrypoint.trim().is_empty();
    if !data_only {
        dodged_package::validate_relative_path(&page.entrypoint)
            .context("некорректный путь к исполняемому файлу")?;
    }
    let mut template =
        base.unwrap_or_else(|| json!({"kind": "game", "requires": [NATIVE_WINDOWS_X64]}));
    let root = template
        .as_object_mut()
        .with_context(|| format!("{EXTRA} — объект JSON"))?;
    root.entry("kind").or_insert_with(|| "game".into());
    root.entry("requires").or_insert_with(|| {
        if data_only {
            json!([DEPS])
        } else {
            json!([NATIVE_WINDOWS_X64])
        }
    });
    root.insert("version".into(), release.to_string().into());
    root.insert(
        "permissions".into(),
        if data_only {
            json!({"internet": false, "lan": false, "clipboard": false})
        } else {
            permissions()
        },
    );
    for name in ["page", "payload"] {
        let field = root.entry(name).or_insert_with(|| json!({}));
        ensure!(field.is_object(), "{name} в {EXTRA} — объект JSON");
    }
    root["page"]["title"] = page.title.clone().into();
    if !page.summary.is_empty() {
        root["page"]["summary"] = page.summary.clone().into();
    }
    if !page.genres.is_empty() {
        root["page"]["genres"] = page.genres.clone().into();
    }
    if let Some(requirements) = page
        .requirements
        .as_ref()
        .and_then(SystemRequirements::cleaned)
    {
        root["page"]["requirements"] = serde_json::to_value(requirements)?;
    }
    if data_only {
        if let Some(payload) = root["payload"].as_object_mut() {
            payload.remove("entrypoint");
        }
    } else {
        root["payload"]["entrypoint"] = page.entrypoint.clone().into();
        let has_uses = root["payload"]
            .get("uses")
            .and_then(Value::as_array)
            .is_some_and(|u| !u.is_empty());
        if has_uses {
            let requires = root["requires"]
                .as_array_mut()
                .with_context(|| format!("requires в {EXTRA} — массив"))?;
            if !requires.iter().any(|r| r == DEPS) {
                requires.push(DEPS.into());
            }
        }
    }
    if page.require_seeding {
        root["payload"]["requireSeeding"] = true.into();
    }
    if let Some(declaration) = assets {
        ensure!(
            !data_only,
            "пакет файлов (deps/1) не использует декларацию оригиналов ({ORIGINALS})"
        );
        root["payload"]["originalAssets"] = serde_json::to_value(reference(declaration))?;
        let requires = root["requires"]
            .as_array_mut()
            .with_context(|| format!("requires в {EXTRA} — массив"))?;
        if !requires.iter().any(|r| r == BYOA) {
            requires.push(BYOA.into());
        }
    }
    page_text_passes(&template["page"])?;
    Ok(template)
}

/// The text rule at publishing (policy §6): the title, the description, the
/// genres and the attribution of the page — typed in the form or taken from
/// `dodged.json` — pass the text filter, or nothing is packed. The refusal
/// names the field and the reason, never the fragment that matched.
fn page_text_passes(page: &Value) -> Result<()> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let genres: Vec<String> = list(&page["genres"]).iter().map(text).collect();
    let sources = list(&page["attribution"]["sources"]);
    let mut credits = sources.iter().flat_map(|source| {
        [
            ("названии оригинала", "title"),
            ("названии студии", "studio"),
        ]
        .map(|(place, field)| (place, text(&source[field])))
    });
    let requirements_hit = page
        .get("requirements")
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::from_value::<SystemRequirements>(value.clone()).ok())
        .and_then(|req| crate::catalog::requirements_refused(&req));
    let found = crate::catalog::refused(&text(&page["title"]), &text(&page["summary"]), &genres)
        .or(requirements_hit)
        .or_else(|| credits.find_map(|(place, text)| Some((place, crate::catalog::fails(&text)?))));
    let Some((place, reason)) = found else {
        return Ok(());
    };
    use dodged_sdk_proto::text::Spam;
    let found = match reason {
        Spam::Link => "ссылка: адрес сайта, в том числе записанный с пробелами или словом «точка»",
        Spam::Contact => "контакт: имя с «@», название мессенджера или номер телефона",
        Spam::Wallet => "адрес кошелька",
        Spam::Word => "слово из списка рекламы и обмана",
    };
    anyhow::bail!(
        "В {place} есть {found}. Лаунчер не публикует и не показывает такой текст: уберите это место и упакуйте игру заново."
    )
}

pub(super) fn reference(bytes: &[u8]) -> ObjectRef {
    ObjectRef {
        blake3: *blake3::hash(bytes).as_bytes(),
        size: bytes.len() as u64,
    }
}

/// The declaration of originals of the draft's folder, its exact bytes.
pub(super) fn declaration(draft: &Draft) -> Result<Option<Vec<u8>>> {
    found(&draft.folder, ORIGINALS)
        .map(|path| read_json(&path, dodged_package::MAX_ORIGINAL_ASSETS_BYTES))
        .transpose()
}

/// The products `assets` requires, as the wizard shows them: by the title
/// the page gives the source, or by the store and its number.
fn products(assets: &dodged_package::OriginalAssets, template: &Value) -> Vec<String> {
    let titles = template["page"]["attribution"]["sources"].as_array();
    let title = |id: &str| {
        let named = titles?.iter().find(|item| item["source"] == id)?;
        Some(named["title"].as_str()?.to_owned())
    };
    assets
        .sources
        .iter()
        .map(|source| {
            title(&source.id).unwrap_or_else(|| match &source.product {
                Product::Steam { app_id } => format!("Steam · AppID {app_id}"),
                Product::SteamWorkshop { app_id, item_id } => {
                    format!("Steam Workshop · AppID {app_id} · {item_id}")
                }
            })
        })
        .collect()
}

/// Packs the folder of the draft: `content.json` is written, the root is
/// checked with a placeholder key (the checks of §4 do not depend on it).
/// `release` is the number the record gives its next release: it is the
/// version of the root. The folder is only read. `parent` is the
/// `manifestHash` a release with sources is a step upon (`payload.parent`,
/// protocol §4) — the current release of its record, else the version that
/// runs (a launcher) or the base of its sources folder (a game, a fork).
/// `stores` are the role's store and the library: the packs of a seeded
/// release lie there, of an installed one — in the library.
pub(super) fn pack(
    root: &Path,
    id: &str,
    page: PageForm,
    release: u32,
    parent: Option<Hash>,
    stores: &[PathBuf],
) -> Result<Draft> {
    pack_in(root, id, page, release, parent, stores, None, None)
}

/// Like [`pack`], writing `blocks/1` packs into `packs_library` (when given)
/// instead of `<app_data>/publish/<id>/packs`, and reusing blocks/packs from
/// `previous_manifest` (the record's current on-chain release in `stores`) or
/// an earlier local draft of the same record when this draft has no prior
/// `content.json` yet.
#[allow(clippy::too_many_arguments)]
pub(super) fn pack_in(
    root: &Path,
    id: &str,
    page: PageForm,
    release: u32,
    parent: Option<Hash>,
    stores: &[PathBuf],
    packs_library: Option<&Path>,
    previous_manifest: Option<Hash>,
) -> Result<Draft> {
    let draft = load(root, id)?;
    let packed = pack_folder(
        root,
        id,
        &draft,
        &page,
        release,
        parent,
        stores,
        packs_library,
        previous_manifest,
    )?;
    keep_packed(root, id, page, packed, packs_library.map(Path::to_path_buf))
}

/// The zstd level of a release; the tests pack at the fastest one.
const LEVEL: i32 = if cfg!(test) {
    1
} else {
    dodged_net::package::ZSTD_LEVEL
};

/// The bytes a packing of `folder` may write: the size of its files — minus
/// files whose exact size matches `before` and every pack covering that file
/// already lies in one of `places`.
pub(super) fn bytes_to_write(
    folder: &Path,
    before: Option<&Content>,
    places: &[&Path],
) -> Result<u64> {
    let lies = |pack: &ObjectRef| {
        let id = dodged_net::ObjectId::from_bytes(pack.blake3);
        places.iter().any(|place| {
            let pack_file = dodged_net::sealed_object_path(place, id);
            let slices_file = dodged_net::slices_object_path(place, id);
            dodged_package::link_free(&pack_file)
                .ok()
                .flatten()
                .is_some_and(|meta| meta.is_file() && meta.len() == pack.size)
                || dodged_package::ResolvedSlices::load(&slices_file, Some(pack.size), None)
                    .is_ok()
        })
    };
    let mut kept: std::collections::HashMap<&str, u64> = std::collections::HashMap::new();
    if let Some(content) = before {
        let pack_ok: Vec<bool> = content.packs.iter().map(lies).collect();
        if content.blocks.is_empty() {
            if pack_ok.iter().all(|&ok| ok) {
                for file in &content.files {
                    kept.insert(file.path.as_str(), file.size);
                }
            }
        } else {
            let mut file_ok = vec![true; content.files.len()];
            let mut f_idx = 0usize;
            let mut f_off = 0u64;
            let mut pos = 0u64;
            for block in &content.blocks {
                let block_start = pos;
                let block_end = pos.saturating_add(block.size);
                pos = block_end;
                let ok = pack_ok.get(block.pack as usize).copied().unwrap_or(false);
                while f_idx < content.files.len() && f_off < block_end {
                    let file = &content.files[f_idx];
                    let f_end = f_off.saturating_add(file.size);
                    if file.size > 0 && f_end > block_start && !ok {
                        file_ok[f_idx] = false;
                    }
                    if f_end <= block_end {
                        f_idx += 1;
                        f_off = f_end;
                    } else {
                        break;
                    }
                }
            }
            for (file, ok) in content.files.iter().zip(file_ok) {
                if ok {
                    kept.insert(file.path.as_str(), file.size);
                }
            }
        }
    }
    let mut bytes = 0u64;
    let mut folders = vec![(folder.to_path_buf(), String::new())];
    while let Some((directory, prefix)) = folders.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if dodged_package::outside_sources(&path) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push((entry.path(), path + "/"));
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let size = entry.metadata()?.len();
            if kept.get(path.as_str()) != Some(&size) {
                bytes = bytes.saturating_add(size);
            }
        }
    }
    Ok(bytes)
}

/// Refuses a packing that needs more than the disk has, before it starts.
pub(super) fn enough_space(need: u64, free: u64) -> Result<()> {
    let gb = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
    ensure!(
        free >= need,
        "Недостаточно места на диске: для упаковки нужно {:.1} ГБ, свободно {:.1} ГБ. Освободите место и упакуйте игру заново.",
        gb(need),
        gb(free)
    );
    Ok(())
}

/// Previous `blocks/1` content for incremental packing: first this draft's own
/// `content.json`, else the record's current on-chain release in `stores`
/// (`previous_manifest`), else the newest sibling draft bound to the same
/// `game_key`. This lets an author pack an update from a brand-new build folder
/// without re-compressing or re-writing unchanged packs.
fn previous_content(
    root: &Path,
    dir: &Path,
    game_key: Option<GameKey>,
    previous_manifest: Option<Hash>,
    stores: &[PathBuf],
) -> Option<Content> {
    if let Some(content) = read_json(&dir.join("content.json"), dodged_package::MAX_CONTENT_BYTES)
        .ok()
        .and_then(|bytes| Content::decode_blocks(&bytes).ok())
    {
        return Some(content);
    }
    if let Some(manifest) = previous_manifest {
        if let Ok(package) = dodged_core::game::read_package(stores, &manifest) {
            if package.manifest.requires(dodged_package::BLOCKS) {
                return Some(package.content);
            }
        }
    }
    let game_key = game_key?;
    let mut best: Option<(Option<std::time::SystemTime>, Content)> = None;
    for (other_id, other) in all(root) {
        if other.list.is_some() || other.game_key != Some(game_key) {
            continue;
        }
        let Ok(other_dir) = draft_dir(root, &other_id) else {
            continue;
        };
        if other_dir == dir {
            continue;
        }
        let path = other_dir.join("content.json");
        let Some(content) = read_json(&path, dodged_package::MAX_CONTENT_BYTES)
            .ok()
            .and_then(|bytes| Content::decode_blocks(&bytes).ok())
        else {
            continue;
        };
        let mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
            best = Some((mtime, content));
        }
    }
    best.map(|(_, content)| content)
}

/// Packs the game `folder` in blocks into `packs` of the draft `dir`. A
/// block the packing before holds — `content.json` of the draft, the record's
/// current release in `stores`, or another draft of the same record — is
/// reused directly without compressing or rewriting unchanged packs.
fn author_game(
    root: &Path,
    folder: &Path,
    dir: &Path,
    packs: &Path,
    game_key: Option<GameKey>,
    previous_manifest: Option<Hash>,
    stores: &[PathBuf],
) -> Result<Authored> {
    let before = previous_content(root, dir, game_key, previous_manifest, stores);
    std::fs::create_dir_all(packs)?;
    let stores: Vec<&Path> = stores.iter().map(PathBuf::as_path).collect();
    let places: Vec<&Path> = stores.iter().copied().chain([packs]).collect();
    let need = bytes_to_write(folder, before.as_ref(), &places)?;
    let free = dodged_net::available_space(packs).context("свободное место на диске не узнано")?;
    enough_space(need, free)?;
    let previous = before.as_ref().map(|content| Previous {
        content,
        packs: &stores,
    });
    author_blocks(folder, packs, previous, LEVEL)
}

/// What is left in `packs` of a draft and is no pack of `content` leaves it:
/// the packs of a packing that was never published.
fn forget_packs(packs: &Path, content: &Content) {
    let named: std::collections::HashSet<String> = content
        .packs
        .iter()
        .map(|pack| hex::encode(pack.blake3))
        .collect();
    for entry in std::fs::read_dir(packs).into_iter().flatten().flatten() {
        let path = entry.path();
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        if !stem.is_some_and(|stem| named.contains(stem)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The long part of [`pack`]: the folder of `draft`, as it was read, is
/// packed into `content.json` — minutes for a large game. A game goes in
/// blocks; a launcher and its sources keep the old form, whole files, which
/// the launchers before `blocks/1` read.
#[allow(clippy::too_many_arguments)]
fn pack_folder(
    root: &Path,
    id: &str,
    draft: &Draft,
    page: &PageForm,
    release: u32,
    parent: Option<Hash>,
    stores: &[PathBuf],
    packs_library: Option<&Path>,
    previous_manifest: Option<Hash>,
) -> Result<Packed> {
    let base = found(&draft.folder, EXTRA)
        .map(|path| -> Result<Value> {
            let bytes = read_json(&path, dodged_package::MAX_MANIFEST_BYTES)?;
            serde_json::from_slice(&bytes).with_context(|| format!("{EXTRA} — не JSON"))
        })
        .transpose()?;
    let assets = declaration(draft)?;
    let mut template = template(base, page, release, assets.as_deref())?;
    // The pictures of the page are the ones of the form and no other: a
    // root names only pictures whose files the draft has.
    let shown = template["page"].as_object_mut().context("page")?;
    let images = &draft.images;
    for (name, image) in [
        ("cover", images.cover),
        ("header", images.header),
        ("hero", images.hero),
    ] {
        shown.remove(name);
        if let Some(image) = image {
            shown.insert(name.into(), serde_json::to_value(image)?);
        }
    }
    shown.remove("screenshots");
    if !draft.images.screenshots.is_empty() {
        let shots = serde_json::to_value(&draft.images.screenshots)?;
        shown.insert("screenshots".into(), shots);
    }
    // The wizard decides the parent, not `dodged.json` of the folder: a
    // release with sources names the one it is a step upon.
    let payload = template["payload"].as_object_mut().context("payload")?;
    payload.remove("parent");
    if let (Some(_), Some(parent)) = (&draft.source, parent) {
        payload.insert("parent".into(), hex::encode(parent).into());
    }
    if launcher(draft) {
        ensure!(
            assets.is_none(),
            "лаунчер не требует оригиналов: уберите {ORIGINALS} из папки сборки"
        );
        ensure!(
            template["payload"]["entrypoint"].as_str().is_some(),
            "лаунчер должен указывать главный EXE"
        );
        template["kind"] = "launcher".into();
        // A launcher's version is the one in its EXE: the self-install
        // compares the same numbers (`setup.rs`); an EXE without one keeps
        // the number of the release.
        let exe =
            (page.entrypoint.split('/')).fold(draft.folder.clone(), |path, part| path.join(part));
        if let Some(version) = crate::setup::file_version(&exe) {
            template["version"] = crate::setup::version_text(version).into();
        }
    }
    let dir = draft_dir(root, id)?;
    let game = template["kind"] == "game";
    // A player's Windows has no redistributable package: what each EXE of
    // the game imports lies next to it — checked before packing, the EXE the
    // launcher starts whatever their names.
    if game {
        let entry = template["payload"]["entrypoint"].as_str();
        let preparer = template["payload"]["prepare"]["entrypoint"].as_str();
        let started: Vec<&str> = [entry, preparer].into_iter().flatten().collect();
        if !started.is_empty() {
            dodged_core::game::pe::check_package(&draft.folder, &started)?;
        }
    }
    let packs = packs_dir(&dir, id, packs_library);
    // Only reuse stores that `stage()` will actually see in the target library
    // (never `old_packs` from another library that `keep_packed` is about to
    // delete). Unchanged blocks from other libraries still copy cleanly via
    // `packs` if written here.
    let authored = match game {
        true => author_game(
            root,
            &draft.folder,
            &dir,
            &packs,
            draft.game_key,
            previous_manifest,
            stores,
        )?,
        false => author_content(&draft.folder)?,
    };
    // A launcher's sources are its whole export (its build needs every
    // file); a game's are the text of its project.
    let (source, binary) = match &draft.source {
        None => (None, (0, 0)),
        Some(folder) if !game => {
            let sources = author_content(folder).context("папка исходников")?;
            (Some(sources), (0, 0))
        }
        Some(folder) => {
            // A working folder goes out only with every merge resolved, as
            // «Предложить» does (§9а.6).
            if let Ok(named) = crate::sources::folder::Folder::read(folder) {
                named.resolved(folder)?;
            }
            let sources = author_game_sources(folder)?;
            let binary = (sources.binary_files, sources.binary_bytes);
            (Some(sources.authored), binary)
        }
    };
    let listing = source.as_ref().map(|s| s.content.as_slice());
    let placeholder = GameKey([0; 32]).to_hex();
    let (_, package) = dodged_net::package::manifest_bytes(
        template.clone(),
        &placeholder,
        &authored.content,
        listing,
    )?;
    let originals = match &assets {
        Some(declaration) => {
            let decoded = package
                .decode_original_assets(declaration)
                .context(ORIGINALS)?;
            products(&decoded, &template)
        }
        None => Vec::new(),
    };
    dodged_package::replace_file(&dir.join("content.json"), &authored.content)?;
    if game {
        forget_packs(&packs, &package.content);
    }
    // The root, the objects of the game and the pictures of the page; then
    // the sources' objects: the listing and its packs.
    let mut objects = package.objects().len() + 1 + draft.images.all().count();
    if let Some(listing) = listing {
        dodged_package::replace_file(&dir.join("source.json"), listing)?;
        let tree = package.manifest.decode_source(listing)?;
        let packs: std::collections::HashSet<Hash> =
            tree.packs.iter().map(|pack| pack.blake3).collect();
        objects += 1 + packs.len();
    }
    Ok(Packed {
        files: authored.files,
        packs: authored.packs,
        bytes: authored.bytes,
        stored: if game { authored.stored } else { 0 },
        compressed: authored.compressed,
        reused: if game {
            authored.blocks - authored.compressed
        } else {
            0
        },
        written_packs: if game { authored.written } else { 0 },
        objects,
        longest_path: authored.longest_path,
        content: reference(&authored.content),
        template,
        originals,
        source: listing.map(reference),
        source_files: source.as_ref().map(|s| s.files),
        source_bytes: source.as_ref().map_or(0, |s| s.bytes),
        binary_files: binary.0,
        binary_bytes: binary.1,
    })
}

/// The end of [`pack`]: what the packing made goes into the draft as it is
/// now — not as it was read before the packing. A picture the form added
/// meanwhile stays in the draft (its release is then packed anew: the root
/// packed here does not name it, and `stage` says so).
fn keep_packed(
    root: &Path,
    id: &str,
    page: PageForm,
    packed: Packed,
    packs_library: Option<PathBuf>,
) -> Result<Draft> {
    let dir = draft_dir(root, id)?;
    update(root, id, |draft| {
        let same_lib = match (&draft.packs_library, &packs_library) {
            (Some(a), Some(b)) => dodged_core::libraries::same_folder(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_lib {
            let old = packs_dir(&dir, id, draft.packs_library.as_deref());
            if old.exists() {
                let _ = std::fs::remove_dir_all(&old);
            }
        }
        draft.page = Some(page);
        draft.folder_bytes = Some(packed.bytes);
        draft.packed = Some(packed);
        draft.packs_library = packs_library;
        draft.manifest = None;
        draft.staged = None;
        if let Some(game) = draft.game_key {
            write_manifest(root, id, draft, game)?;
        }
        Ok(draft.clone())
    })
}

/// `manifest.json` of the draft for record `game`.
fn write_manifest(root: &Path, id: &str, draft: &mut Draft, game: GameKey) -> Result<()> {
    let packed = draft.packed.as_ref().context("сначала упакуйте игру")?;
    let dir = draft_dir(root, id)?;
    let content = std::fs::read(dir.join("content.json"))?;
    ensure!(
        reference(&content) == packed.content,
        "content.json черновика изменился: упакуйте игру заново"
    );
    let source = match packed.source {
        Some(expected) => {
            let listing = std::fs::read(dir.join("source.json"))?;
            ensure!(
                reference(&listing) == expected,
                "source.json черновика изменился: упакуйте релиз заново"
            );
            Some(listing)
        }
        None => None,
    };
    let (bytes, _) = dodged_net::package::manifest_bytes(
        packed.template.clone(),
        &game.to_hex(),
        &content,
        source.as_deref(),
    )?;
    let hash = hex::encode(blake3::hash(&bytes).as_bytes());
    dodged_package::replace_file(&dir.join("manifest.json"), &bytes)?;
    if draft.manifest.as_deref() != Some(&hash) {
        draft.staged = None;
    }
    draft.game_key = Some(game);
    draft.manifest = Some(hash);
    Ok(())
}

pub(super) fn bind(root: &Path, id: &str, game: GameKey) -> Result<Draft> {
    update(root, id, |draft| {
        if draft.packed.is_some() {
            write_manifest(root, id, draft, game)?;
        } else {
            draft.game_key = Some(game);
            draft.manifest = None;
            draft.staged = None;
        }
        draft.registering = None;
        Ok(draft.clone())
    })
}

fn page_from_manifest(manifest: &Manifest) -> (PageForm, PageImages) {
    let page = &manifest.page;
    let form = PageForm {
        title: page.title.clone(),
        entrypoint: manifest
            .game()
            .and_then(|g| g.entrypoint.clone())
            .unwrap_or_default(),
        summary: page.summary.clone(),
        genres: page.genres.clone(),
        require_seeding: manifest.require_seeding(),
        requirements: page.requirements.as_ref().and_then(SystemRequirements::cleaned),
    };
    let images = PageImages {
        cover: page.cover,
        header: page.header,
        hero: page.hero,
        screenshots: page
            .screenshots
            .iter()
            .take(crate::catalog::PAGE_SCREENSHOTS)
            .copied()
            .collect(),
    };
    (form, images)
}

fn read_verified_object(
    stores: &[PathBuf],
    root: &Path,
    preferred_draft: Option<&str>,
    object: &ObjectRef,
    max: u64,
) -> Option<Vec<u8>> {
    if object.size == 0 || object.size > max {
        return None;
    }
    let matches = |bytes: &[u8]| {
        bytes.len() as u64 == object.size && blake3::hash(bytes).as_bytes() == &object.blake3
    };
    let oid = dodged_net::ObjectId::from_bytes(object.blake3);
    for store in stores {
        let path = dodged_net::sealed_object_path(store, oid);
        if let Ok(bytes) = read_json(&path, object.size) {
            if matches(&bytes) {
                return Some(bytes);
            }
        }
    }
    if let Some(source_id) = preferred_draft {
        if let Ok(path) = image_path(root, source_id, &object.blake3) {
            if let Ok(bytes) = read_json(&path, object.size) {
                if matches(&bytes) {
                    return Some(bytes);
                }
            }
        }
    }
    for (other_id, other) in all(root) {
        if other.list.is_some() {
            continue;
        }
        if other.images.all().any(|img| img == object) {
            if let Ok(path) = image_path(root, &other_id, &object.blake3) {
                if let Ok(bytes) = read_json(&path, object.size) {
                    if matches(&bytes) {
                        return Some(bytes);
                    }
                }
            }
        }
    }
    None
}

fn manifest_from_stores(stores: &[PathBuf], hash: &Hash, game: GameKey) -> Option<Manifest> {
    let oid = dodged_net::ObjectId::from_bytes(*hash);
    for store in stores {
        let path = dodged_net::sealed_object_path(store, oid);
        let Ok(bytes) = read_json(&path, dodged_package::MAX_MANIFEST_BYTES) else {
            continue;
        };
        let Ok(manifest) = Manifest::decode_verified(hash, &bytes) else {
            continue;
        };
        if manifest.kind == dodged_package::Kind::Game && manifest.check_record(&game.0).is_ok() {
            return Some(manifest);
        }
    }
    None
}

/// Previous published (or sibling-draft) page metadata and images of the
/// record bound to `draft`, read from local `stores` or local drafts.
pub(super) fn previous_release(
    root: &Path,
    id: &str,
    draft: &Draft,
    current_manifest: Option<Hash>,
    stores: &[PathBuf],
) -> Option<PreviousRelease> {
    if draft.list.is_some() || launcher(draft) {
        return None;
    }
    let game = draft.game_key?;
    let mut found: Option<(PageForm, PageImages, Option<String>)> = None;
    if let Some(hash) = current_manifest {
        if let Some(manifest) = manifest_from_stores(stores, &hash, game) {
            let (page, images) = page_from_manifest(&manifest);
            found = Some((page, images, None));
        }
    }
    if found.is_none() {
        let mut best: Option<(
            (bool, bool, Option<std::time::SystemTime>),
            String,
            Draft,
            Option<Manifest>,
        )> = None;
        for (other_id, other) in all(root) {
            if other.list.is_some() || launcher(&other) || other.game_key != Some(game) {
                continue;
            }
            let Ok(dir) = draft_dir(root, &other_id) else {
                continue;
            };
            let manifest_path = dir.join("manifest.json");
            let manifest = read_json(&manifest_path, dodged_package::MAX_MANIFEST_BYTES)
                .ok()
                .and_then(|bytes| Manifest::decode(&bytes).ok())
                .filter(|m| m.kind == dodged_package::Kind::Game && m.check_record(&game.0).is_ok());
            // For the same draft, only a committed manifest counts as a previous release.
            if other_id == id && manifest.is_none() {
                continue;
            }
            if manifest.is_none() && other.page.is_none() && other.images.is_empty() {
                continue;
            }
            let staged = other.staged.is_some() && other.staged == other.manifest;
            let mtime = std::fs::metadata(&manifest_path)
                .ok()
                .and_then(|m| m.modified().ok())
                .or_else(|| {
                    std::fs::metadata(dir.join("draft.json"))
                        .ok()
                        .and_then(|m| m.modified().ok())
                });
            let rank = (staged, manifest.is_some(), mtime);
            if best.as_ref().is_none_or(|(prev, _, _, _)| rank > *prev) {
                best = Some((rank, other_id, other, manifest));
            }
        }
        if let Some((_, other_id, other, manifest)) = best {
            let (page, images) = match manifest {
                Some(m) => page_from_manifest(&m),
                None => (other.page.unwrap_or_default(), other.images),
            };
            found = Some((page, images, Some(other_id)));
        }
    }
    let (page, images, source_draft) = found?;
    let has_images = images.all().all(|img| {
        read_verified_object(
            stores,
            root,
            source_draft.as_deref(),
            img,
            dodged_package::MAX_IMAGE_BYTES,
        )
        .is_some()
    });
    Some(PreviousRelease {
        page,
        images,
        source_draft,
        has_images,
    })
}

fn resolve_entrypoint(folder: &Path, current: &str, previous: &str) -> String {
    let exists = |rel: &str| {
        !rel.trim().is_empty()
            && rel
                .split('/')
                .fold(folder.to_path_buf(), |p, part| p.join(part))
                .is_file()
    };
    if exists(previous) {
        return previous.to_owned();
    }
    if exists(current) {
        return current.to_owned();
    }
    super::view::executables(folder)
        .1
        .unwrap_or_else(|| current.to_owned())
}

/// Copies the requested slice of the record's previous release (`All`, `Info`,
/// `Images`, or `Requirements`) into draft `id`, including verified image files
/// copied from local `stores` or a sibling draft.
pub(super) fn reuse_previous(
    root: &Path,
    id: &str,
    current_manifest: Option<Hash>,
    stores: &[PathBuf],
    scope: ReuseScope,
) -> Result<Draft> {
    let draft = load(root, id)?;
    let prev = previous_release(root, id, &draft, current_manifest, stores)
        .context("данные прошлого релиза не найдены на этом компьютере")?;
    let copy_images = matches!(scope, ReuseScope::All | ReuseScope::Images);
    let mut copied_images = PageImages::default();
    if copy_images {
        let copy_one = |img: ObjectRef| -> Result<Option<ObjectRef>> {
            let Some(bytes) = read_verified_object(
                stores,
                root,
                prev.source_draft.as_deref(),
                &img,
                dodged_package::MAX_IMAGE_BYTES,
            ) else {
                return Ok(None);
            };
            let dest = image_path(root, id, &img.blake3)?;
            std::fs::create_dir_all(dest.parent().context("папка картинок")?)?;
            dodged_package::replace_file(&dest, &bytes)?;
            Ok(Some(img))
        };
        if let Some(cover) = prev.images.cover {
            copied_images.cover = copy_one(cover)?;
        }
        if let Some(header) = prev.images.header {
            copied_images.header = copy_one(header)?;
        }
        if let Some(hero) = prev.images.hero {
            copied_images.hero = copy_one(hero)?;
        }
        for shot in &prev.images.screenshots {
            if let Some(kept) = copy_one(*shot)? {
                copied_images.screenshots.push(kept);
            }
        }
    }
    let (before_images, next) = update(root, id, |draft| {
        let before_images = draft.images.clone();
        let mut page = draft.page.clone().unwrap_or_default();
        match scope {
            ReuseScope::All => {
                let entrypoint = resolve_entrypoint(&draft.folder, &page.entrypoint, &prev.page.entrypoint);
                page = PageForm {
                    entrypoint,
                    ..prev.page.clone()
                };
                draft.images = copied_images.clone();
            }
            ReuseScope::Info => {
                let entrypoint = resolve_entrypoint(&draft.folder, &page.entrypoint, &prev.page.entrypoint);
                page.title = prev.page.title.clone();
                page.entrypoint = entrypoint;
                page.summary = prev.page.summary.clone();
                page.genres = prev.page.genres.clone();
                page.require_seeding = prev.page.require_seeding;
            }
            ReuseScope::Requirements => {
                page.requirements = prev.page.requirements.clone();
            }
            ReuseScope::Images => {
                draft.images = copied_images.clone();
            }
        }
        draft.page = Some(page);
        draft.packed = None;
        draft.manifest = None;
        draft.staged = None;
        Ok((before_images, draft.clone()))
    })?;
    if copy_images {
        for gone in before_images
            .all()
            .filter(|old| next.images.all().all(|kept| kept.blake3 != old.blake3))
        {
            if let Ok(path) = image_path(root, id, &gone.blake3) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    Ok(next)
}

/// When a fresh empty draft is bound to an existing record, pre-fills its page
/// and images from the record's previous release if available locally.
pub(super) fn prefill_if_empty(
    root: &Path,
    id: &str,
    current_manifest: Option<Hash>,
    stores: &[PathBuf],
) -> Result<Draft> {
    let draft = load(root, id)?;
    let blank_page = draft.page.as_ref().is_none_or(|p| {
        p.title.trim().is_empty()
            && p.summary.trim().is_empty()
            && p.genres.is_empty()
            && p.requirements.is_none()
    });
    if blank_page && draft.images.is_empty() {
        if let Ok(filled) = reuse_previous(root, id, current_manifest, stores, ReuseScope::All) {
            return Ok(filled);
        }
    }
    Ok(draft)
}

/// Puts the package of the draft into `store` (the role's PackStore); a pack
/// the role serves from the `library` (an installed release) is not copied.
#[cfg(test)]
pub(super) fn stage(root: &Path, id: &str, store: &Path, library: Option<&Path>) -> Result<Hash> {
    stage_with_covers(root, id, store, library, &[])
}

/// Like [`stage`], reading cached list covers from `cover_stores` (every
/// library's pack and download stores, not the empty staging directory).
pub(super) fn stage_with_covers(
    root: &Path,
    id: &str,
    store: &Path,
    library: Option<&Path>,
    cover_stores: &[PathBuf],
) -> Result<Hash> {
    let draft = load(root, id)?;
    if draft.list.is_some() {
        return super::list::stage(root, &draft, store, cover_stores);
    }
    let manifest = draft
        .manifest
        .as_deref()
        .context("сначала свяжите игру с записью")?;
    let dir = draft_dir(root, id)?;
    let store = dodged_net::PackStore::open_with_library(store, library.map(Path::to_path_buf))?;
    let listing = dir.join("source.json");
    let images = draft.images.all();
    let images = images
        .map(|image| image_path(root, id, &image.blake3))
        .collect::<Result<Vec<_>>>()?;
    let packs = packs_dir(&dir, id, draft.packs_library.as_deref());
    let (hash, _) = dodged_net::package::stage_package_with_packs(
        &store,
        &dir.join("manifest.json"),
        &dir.join("content.json"),
        &draft.folder,
        found(&draft.folder, ORIGINALS).as_deref(),
        draft
            .source
            .as_deref()
            .map(|folder| (listing.as_path(), folder)),
        &images,
        Some(&packs),
    )
    .context("релиз не разложен: если картинки страницы менялись, упакуйте игру заново")?;
    ensure!(
        hash.to_hex().as_str() == manifest,
        "manifest.json черновика изменился: свяжите игру с записью заново"
    );
    Ok(*hash.as_bytes())
}

/// After a layout that failed: the packs of the draft still in `staging`
/// (the role did not take them) go back to `packs` of the draft, and the
/// next press lays them out again without packing.
pub(super) fn give_back(root: &Path, id: &str, staging: &Path) {
    let Ok(dir) = draft_dir(root, id) else {
        return;
    };
    let packs_library = load(root, id).ok().and_then(|draft| draft.packs_library);
    let packs = packs_dir(&dir, id, packs_library.as_deref());
    let content = read_json(&dir.join("content.json"), dodged_package::MAX_CONTENT_BYTES)
        .ok()
        .and_then(|bytes| Content::decode_blocks(&bytes).ok());
    for pack in content.iter().flat_map(|content| &content.packs) {
        let name = format!("{}.pack", hex::encode(pack.blake3));
        let kept = packs.join(&name);
        if !kept.exists() {
            let _ = std::fs::rename(staging.join(&name), kept);
        }
    }
}

#[cfg(test)]
mod text_filter_tests {
    use super::*;

    /// The categories of the showcase are genres a page may carry: each
    /// passes the text rule and lands in `page.genres`.
    #[test]
    fn the_categories_of_the_showcase_are_genres_of_the_page() {
        let mut page = form("Игра", "");
        page.genres = [
            "Экшен",
            "RPG",
            "Стратегия",
            "Симулятор",
            "Мультиплеер",
            "Инди",
        ]
        .map(String::from)
        .to_vec();
        let root = template(None, &page, 1, None).unwrap();
        assert_eq!(root["page"]["genres"].as_array().unwrap().len(), 6);
        // Nothing ticked: what `dodged.json` names stays.
        let base = json!({"page": {"genres": ["Shooter"]}});
        let root = template(Some(base), &form("Игра", ""), 1, None).unwrap();
        assert_eq!(root["page"]["genres"], json!(["Shooter"]));
    }

    fn form(title: &str, summary: &str) -> PageForm {
        PageForm {
            title: title.into(),
            entrypoint: "Game.exe".into(),
            summary: summary.into(),
            genres: Vec::new(),
            require_seeding: false,
            requirements: None,
        }
    }

    /// What `template` answers to the form, and to `dodged.json` under a
    /// clean form: the refusal, or nothing.
    fn refusal(base: Option<Value>, page: &PageForm) -> Option<String> {
        let refused = template(base, page, 1, None).err();
        refused.map(|error| format!("{error:#}"))
    }

    /// Policy §6: a title or a description with a link (masked too), a
    /// contact, a wallet address or a listed word is refused, and the refusal
    /// names the field and the reason in plain words without the fragment.
    #[test]
    fn each_kind_of_spam_is_refused_in_the_title_and_in_the_description() {
        let kinds = [
            ("Сайт игры: example.com", "ссылка", "example"),
            ("заходи на example точка com", "ссылка", "example"),
            ("Пишите @vasya_dev", "контакт", "vasya"),
            ("наш Дискорд", "контакт", "Дискорд"),
            (
                "Донаты: EQBvW8Z5huBkMJYdnfAEM5JqTNkuWX3diqYENkWsIL0XggGG",
                "адрес кошелька",
                "EQBv",
            ),
            ("🔥казино🔥", "слово из списка рекламы и обмана", "казино"),
        ];
        for (text, reason, fragment) in kinds {
            let fields = [
                (form(text, "Описание"), "В названии есть "),
                (form("Игра", text), "В описании есть "),
                // The filter does not join the lines of a description, and
                // does not lose a line either.
                (
                    form("Игра", &format!("Строка 1\n{text}\nСтрока 3")),
                    "В описании есть ",
                ),
            ];
            for (page, place) in fields {
                let said = refusal(None, &page).expect(text);
                assert!(said.starts_with(&format!("{place}{reason}")), "{said}");
                assert!(!said.contains(fragment), "{said}");
            }
        }
    }

    /// The same rule for what `dodged.json` of the folder gives: genres,
    /// the attribution, and a description the form left empty.
    #[test]
    fn spam_from_the_file_of_the_folder_is_refused() {
        let clean = form("Игра", "");
        let source = |title: &str, studio: &str| {
            json!({"page": {"attribution": {"independentProject": true,
                "sources": [{"source": "base", "title": title, "studio": studio}]}}})
        };
        let cases = [
            (
                json!({"page": {"genres": ["Шутер", "t.me/promo"]}}),
                "В жанре есть ссылка",
            ),
            (
                json!({"page": {"genres": ["giveaway"]}}),
                "В жанре есть слово из списка",
            ),
            (
                json!({"page": {"summary": "Telegram"}}),
                "В описании есть контакт",
            ),
            (
                source("Base Game — www.example", "Studio"),
                "В названии оригинала есть ссылка",
            ),
            (
                source("Base Game", "Studio @studio_dev"),
                "В названии студии есть контакт",
            ),
        ];
        for (base, start) in cases {
            let said = refusal(Some(base), &clean).expect(start);
            assert!(said.starts_with(start), "{said}");
        }
        // The title of the form replaces the one of the file: only the text
        // that goes into the manifest is checked.
        assert_eq!(
            refusal(Some(json!({"page": {"title": "example.com"}})), &clean),
            None
        );
    }

    /// Clean text passes, also where a simpler filter would stumble: dots in
    /// names and versions, a sentence end, lines, a list of genres.
    #[test]
    fn clean_text_is_packed() {
        let titles = [
            "Counter-Strike 1.6",
            "S.T.A.L.K.E.R.",
            "Dr. Who",
            "Dr.Web",
            "Version 1.2.3",
            "Казинова",
            "Тор и молот",
            "Seed of Life: a phrase book",
        ];
        let summary = "Easy to learn. Fun to master.\nНаписано на .NET, 1920x1080, 60 FPS.\n\
            Wait... what? Airdropped supplies and a private keyboard.\nPro tip: читайте readme.txt";
        let base = json!({"page": {"genres": ["Shooter", "Online", "Co-op"], "attribution": {
            "independentProject": true,
            "sources": [{"source": "base", "title": "Base Game 2", "studio": "Studio a.s."}]}}});
        for title in titles {
            let page = form(title, summary);
            assert_eq!(refusal(Some(base.clone()), &page), None, "{title}");
            assert_eq!(refusal(None, &page), None, "{title}");
        }
    }

    /// The refusal comes before anything is written: the draft keeps no
    /// `content.json` and no page.
    #[test]
    fn a_refused_page_writes_nothing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (root, folder) = (dir.path().join("publish"), dir.path().join("game"));
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("Game.exe"), dodged_core::game::pe::fixture(&[]))?;
        let (id, _) = open_folder(&root, &folder)?;
        let store = dir.path().join("store");
        let refused = pack(&root, &id, form("Игра", "bit.ly/abc"), 1, None, &[store.clone()]).unwrap_err();
        assert!(format!("{refused:#}").starts_with("В описании есть ссылка"));
        let kept = load(&root, &id)?;
        assert!(kept.page.is_none() && kept.packed.is_none());
        assert!(!draft_dir(&root, &id)?.join("content.json").exists());
        // The same folder with a clean page is packed.
        let packed = pack(&root, &id, form("Игра", "Описание"), 1, None, &[store.clone()])?;
        assert!(packed.packed.is_some());
        Ok(())
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use base64::Engine;

    fn sent(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// Own bytes with the head of a still WebP of 600 × 900, `size` long.
    fn webp(size: usize, fill: u8) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9D\x01\x2A\x58\x02\x84\x03".to_vec();
        bytes.resize(size, fill);
        bytes
    }

    /// Own bytes with the head of a JPEG of 600 × 900.
    fn jpeg(fill: u8) -> Vec<u8> {
        let head = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x03, 0x84, 0x02, 0x58,
        ];
        [&head[..], &[fill; 40]].concat()
    }

    fn form() -> PageForm {
        PageForm {
            title: "Игра".into(),
            entrypoint: "Game.exe".into(),
            summary: String::new(),
            genres: Vec::new(),
            require_seeding: false,
            requirements: None,
        }
    }

    /// A draft of an own folder: an EXE that never runs here. `extra` is its
    /// `dodged.json`.
    fn draft(dir: &Path, extra: Option<Value>) -> Result<(PathBuf, String)> {
        let (root, folder) = (dir.join("publish"), dir.join("game"));
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("Game.exe"), dodged_core::game::pe::fixture(&[]))?;
        if let Some(extra) = extra {
            std::fs::write(folder.join(EXTRA), serde_json::to_vec(&extra)?)?;
        }
        let (id, _) = open_folder(&root, &folder)?;
        Ok((root, id))
    }

    fn has(store: &Path, hash: Hash) -> bool {
        dodged_net::sealed_object_path(store, dodged_net::ObjectId::from_bytes(hash)).is_file()
    }

    /// Defect 5 of the review of 11.11: the packing read the draft at its
    /// start and wrote it whole minutes later, so a picture the form added
    /// meanwhile was lost. Now the end of the packing changes the draft as
    /// it is then: the picture stays, and so does what the packing made.
    #[test]
    fn a_picture_added_while_the_folder_is_packed_is_not_lost() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (root, id) = draft(dir.path(), None)?;
        let read_at_the_start = load(&root, &id)?;
        let store = dir.path().join("store");
        let packed = pack_folder(
            &root,
            &id,
            &read_at_the_start,
            &form(),
            1,
            None,
            &[store.clone()],
            None,
            None,
        )?;
        let cover = webp(64, 1);
        let image = sent(&cover);
        change_images(&root, &id, ImageChange::Cover { image })?;
        let kept = keep_packed(&root, &id, form(), packed, None)?;
        assert_eq!(kept.images.cover, Some(reference(&cover)));
        assert!(kept.packed.is_some() && kept.page.is_some());
        assert_eq!(load(&root, &id)?.images.cover, Some(reference(&cover)));
        // The root packed before the picture does not name it: the release
        // is not staged until the folder is packed anew.
        bind(&root, &id, GameKey([1; 32]))?;
        let stale = stage(&root, &id, &dir.path().join("store"), None).unwrap_err();
        assert!(format!("{stale:#}").contains("упакуйте игру заново"));
        Ok(())
    }

    /// Policy §8: the cover and the screenshots of the form are copies in
    /// the draft, named by the root and put into the store with the release;
    /// a picture `dodged.json` names is not: its file is nowhere. A removed
    /// picture leaves the draft, and the release packed before it is staged
    /// no more.
    #[test]
    fn the_pictures_of_the_form_go_into_the_root_and_the_store() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let foreign = json!({"page": {"cover": reference(b"a picture nobody has"),
            "header": reference(b"a header nobody has"), "hero": reference(b"a hero nobody has"),
            "screenshots": [reference(b"another one")]}});
        let (root, id) = draft(dir.path(), Some(foreign))?;
        let (cover, first, second) = (webp(64, 1), jpeg(2), webp(96, 3));
        let change = |change| change_images(&root, &id, change);
        change(ImageChange::Cover {
            image: sent(&webp(32, 9)),
        })?;
        // A new cover replaces the one before it, whose file leaves the draft.
        change(ImageChange::Cover {
            image: sent(&cover),
        })?;
        change(ImageChange::Screenshot {
            image: sent(&first),
        })?;
        change(ImageChange::Screenshot {
            image: sent(&second),
        })?;
        // The same picture twice is one screenshot.
        change(ImageChange::Screenshot {
            image: sent(&first),
        })?;
        // The header and the hero (formats of Steam) are pictures like the
        // cover.
        let (header, hero) = (webp(80, 4), jpeg(5));
        change(ImageChange::Header {
            image: sent(&header),
        })?;
        let images = change(ImageChange::Hero { image: sent(&hero) })?;
        assert_eq!(images.cover, Some(reference(&cover)));
        assert_eq!(images.header, Some(reference(&header)));
        assert_eq!(images.hero, Some(reference(&hero)));
        assert_eq!(images.screenshots, [reference(&first), reference(&second)]);
        let files = std::fs::read_dir(draft_dir(&root, &id)?.join("images"))?.count();
        assert_eq!(files, 5);
        let shown = image_url(&root, &id, &hex::encode(reference(&first).blake3))?;
        assert_eq!(shown, format!("data:image/jpeg;base64,{}", sent(&first)));
        assert!(image_url(&root, &id, &"0".repeat(64)).is_err());

        let packed = pack(&root, &id, form(), 1, None, &[dir.path().join("store")])?;
        let facts = packed.packed.as_ref().unwrap();
        // The root, content.json, the pack of the EXE and dodged.json, and
        // five pictures.
        assert_eq!(facts.objects, 8);
        let bound = bind(&root, &id, GameKey([1; 32]))?;
        let bytes = std::fs::read(draft_dir(&root, &id)?.join("manifest.json"))?;
        let page = dodged_package::Manifest::decode(&bytes)?.page;
        assert_eq!(page.cover, Some(reference(&cover)));
        assert_eq!(page.header, Some(reference(&header)));
        assert_eq!(page.hero, Some(reference(&hero)));
        assert_eq!(page.screenshots, [reference(&first), reference(&second)]);
        let store = dir.path().join("store");
        let staged = stage(&root, &id, &store, None)?;
        assert_eq!(Some(hex::encode(staged)), bound.manifest);
        for picture in [&cover, &first, &second, &header, &hero] {
            assert!(has(&store, reference(picture).blake3));
        }

        let blake3 = hex::encode(reference(&second).blake3);
        let images = change(ImageChange::Remove { blake3 })?;
        assert_eq!(images.screenshots, [reference(&first)]);
        let files = std::fs::read_dir(draft_dir(&root, &id)?.join("images"))?.count();
        assert_eq!(files, 4);
        let other = dir.path().join("other-store");
        let refused = stage(&root, &id, &other, None).unwrap_err();
        assert!(format!("{refused:#}").contains("упакуйте игру заново"));
        assert!(!has(&other, staged));
        // Without pictures in the form the root names none.
        let left = [&cover, &first, &header, &hero];
        for blake3 in left.map(|picture| hex::encode(reference(picture).blake3)) {
            change(ImageChange::Remove { blake3 })?;
        }
        pack(&root, &id, form(), 2, None, &[other.clone()])?;
        bind(&root, &id, GameKey([1; 32]))?;
        let bytes = std::fs::read(draft_dir(&root, &id)?.join("manifest.json"))?;
        let page = dodged_package::Manifest::decode(&bytes)?.page;
        assert_eq!(page.images().count(), 0);
        stage(&root, &id, &other, None)?;
        Ok(())
    }

    /// What the window sends is checked anew: a still WebP or JPEG within
    /// the limit of its place, at most eight screenshots. A refusal says why
    /// and changes nothing.
    #[test]
    fn a_picture_that_is_not_what_the_window_makes_is_refused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (root, id) = draft(dir.path(), None)?;
        let refusal = |change| {
            let refused = change_images(&root, &id, change).unwrap_err();
            format!("{refused:#}")
        };
        let mut animated = webp(64, 0);
        animated[12..16].copy_from_slice(b"VP8X");
        animated[20] = 0x02;
        // A few bytes that say 16384 × 16384 pixels.
        let mut huge = webp(64, 0);
        huge[12..25].copy_from_slice(b"VP8L\x0d\0\0\0\x2f\xff\xff\xff\x0f");
        let foreign: [&[u8]; 7] = [
            b"\x89PNG\r\n\x1a\n own png",
            b"GIF89a own gif",
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
            b"BM own bitmap",
            b"",
            &animated,
            &huge,
        ];
        for bytes in foreign {
            for image in [sent(bytes), "не base64".to_owned()] {
                let said = refusal(ImageChange::Cover {
                    image: image.clone(),
                });
                assert!(said.starts_with("Картинка не"), "{said}");
                let said = refusal(ImageChange::Screenshot { image });
                assert!(said.starts_with("Картинка не"), "{said}");
            }
        }
        let cover = ImageChange::Cover {
            image: sent(&webp(256 * 1024 + 1, 1)),
        };
        assert!(refusal(cover).starts_with("Картинка «Обложка» больше 256 КиБ"));
        let shot = ImageChange::Screenshot {
            image: sent(&webp(512 * 1024 + 1, 1)),
        };
        assert!(refusal(shot).starts_with("Картинка «Скриншот» больше 512 КиБ"));
        let header = ImageChange::Header {
            image: sent(&webp(256 * 1024 + 1, 1)),
        };
        assert!(refusal(header).starts_with("Картинка «Баннер» больше 256 КиБ"));
        let hero = ImageChange::Hero {
            image: sent(&webp((1 << 20) + 1, 1)),
        };
        assert!(refusal(hero).starts_with("Картинка «Фон страницы» больше 1024 КиБ"));
        assert_eq!(load(&root, &id)?.images, PageImages::default());
        assert!(!draft_dir(&root, &id)?.join("images").exists());

        // The limits themselves pass; the ninth screenshot does not.
        for change in [
            ImageChange::Header {
                image: sent(&webp(256 * 1024, 2)),
            },
            ImageChange::Hero {
                image: sent(&webp(1 << 20, 3)),
            },
        ] {
            change_images(&root, &id, change)?;
        }
        change_images(
            &root,
            &id,
            ImageChange::Cover {
                image: sent(&webp(256 * 1024, 1)),
            },
        )?;
        change_images(
            &root,
            &id,
            ImageChange::Screenshot {
                image: sent(&webp(512 * 1024, 0)),
            },
        )?;
        for fill in 1..8 {
            change_images(
                &root,
                &id,
                ImageChange::Screenshot {
                    image: sent(&jpeg(fill)),
                },
            )?;
        }
        let ninth = ImageChange::Screenshot {
            image: sent(&jpeg(9)),
        };
        assert!(refusal(ninth).starts_with("Скриншотов — не больше 8"));
        assert_eq!(load(&root, &id)?.images.screenshots.len(), 8);
        Ok(())
    }

    /// A launcher names the version that runs as its parent
    /// (`payload.parent`), whatever `dodged.json` of the folder says; with
    /// no running version to name (a build of an installer) it names none.
    /// A game has no such field.
    #[test]
    fn a_launcher_is_a_step_upon_the_running_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let typed = json!({"payload": {"parent": "ab".repeat(32)}});
        let (root, id) = draft(dir.path(), Some(typed))?;
        let parent_of = |root: &Path, id: &str| -> Result<Option<Hash>> {
            bind(root, id, GameKey([1; 32]))?;
            let bytes = std::fs::read(draft_dir(root, id)?.join("manifest.json"))?;
            Ok(dodged_package::Manifest::decode(&bytes)?.parent())
        };
        pack(
            &root,
            &id,
            form(),
            1,
            Some([7; 32]),
            &[dir.path().join("store")],
        )?;
        assert_eq!(parent_of(&root, &id)?, None, "a game");

        let sources = dir.path().join("sources");
        std::fs::create_dir_all(&sources)?;
        std::fs::write(sources.join("Cargo.toml"), b"[package]")?;
        std::fs::create_dir_all(sources.join("tools"))?;
        std::fs::write(sources.join(dodged_net::package::LAUNCHER_RECIPE), b"{}")?;
        let mut launcher = load(&root, &id)?;
        launcher.source = Some(sources.canonicalize()?);
        save(&root, &id, &launcher)?;
        pack(
            &root,
            &id,
            form(),
            2,
            Some([7; 32]),
            &[dir.path().join("store")],
        )?;
        assert_eq!(parent_of(&root, &id)?, Some([7; 32]));
        assert!(super::launcher(&load(&root, &id)?), "told by its recipe");
        pack(&root, &id, form(), 3, None, &[dir.path().join("store")])?;
        assert_eq!(parent_of(&root, &id)?, None, "not the one of dodged.json");
        Ok(())
    }

    /// A working folder with a merge left unresolved is not packed: its
    /// conflict markers would go to every player.
    #[test]
    fn a_working_folder_with_conflicts_is_not_packed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (root, id) = draft(dir.path(), None)?;
        let sources = dir.path().join("sources");
        std::fs::create_dir_all(&sources)?;
        let conflicted = "<<<<<<< mine\na\n=======\nb\n>>>>>>> change\n";
        std::fs::write(sources.join("main.gd"), conflicted)?;
        let mut folder = crate::sources::folder::Folder::new(-3, GameKey([2; 32]), &[9; 32]);
        folder.conflicts = vec!["main.gd".into()];
        folder.write(&sources)?;
        set_source(&root, &id, Some(&sources))?;
        let store = [dir.path().join("store")];
        let refused = pack(&root, &id, form(), 1, None, &store).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains("метки конфликта"), "{refused}");
        std::fs::write(sources.join("main.gd"), "a\n")?;
        pack(&root, &id, form(), 1, None, &store)?;
        Ok(())
    }

    /// A fork remembers its origin: the first release of a game whose
    /// sources folder is a working folder names the base of that folder.
    #[test]
    fn a_fork_is_a_step_upon_the_base_of_its_sources_folder() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut draft = Draft::default();
        assert_eq!(fork_base(&draft), None, "no sources");
        draft.source = Some(dir.path().to_path_buf());
        assert_eq!(fork_base(&draft), None, "a plain folder");
        let folder = crate::sources::folder::Folder::new(-3, GameKey([2; 32]), &[9; 32]);
        folder.write(dir.path())?;
        assert_eq!(fork_base(&draft), Some([9; 32]));
        Ok(())
    }

    /// Packing into an added library keeps `packs/` out of `app_data/publish`,
    /// stages from that library, restores on `give_back`, and cleans up on `forget`.
    #[test]
    fn pack_in_added_library_keeps_packs_off_default_root() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (root, id) = draft(dir.path(), None)?;
        let lib = dir.path().join("D_DODGEDLibrary");
        std::fs::create_dir_all(&lib)?;
        let packed = pack_in(&root, &id, form(), 1, None, &[], Some(&lib), None)?;
        assert_eq!(packed.packs_library.as_deref(), Some(lib.as_path()));
        let draft_dir = draft_dir(&root, &id)?;
        assert!(
            !draft_dir.join("packs").exists(),
            "no packs written into app_data/publish"
        );
        let lib_packs = packs_dir(&draft_dir, &id, Some(&lib));
        let pack_files: Vec<_> = std::fs::read_dir(&lib_packs)?
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("pack"))
            .collect();
        assert!(!pack_files.is_empty(), "packs written into added library");

        bind(&root, &id, GameKey([5; 32]))?;
        let staging = dir.path().join("staging");
        std::fs::create_dir_all(&staging)?;
        let hash = stage(&root, &id, &staging, None)?;
        assert_eq!(hex::encode(hash), load(&root, &id)?.manifest.unwrap());
        give_back(&root, &id, &staging);
        assert!(
            std::fs::read_dir(&lib_packs)?
                .filter_map(|e| e.ok())
                .any(|e| e.path().extension().and_then(|s| s.to_str()) == Some("pack")),
            "give_back returns packs to the added library"
        );

        forget(&root, &id)?;
        assert!(!draft_dir.exists());
        assert!(!lib.join("publish").join(&id).exists());
        Ok(())
    }

    /// Binding a brand-new build folder (`game_v2/`) to an existing record
    /// BEFORE packing lets `pack_in` load the record's previous release from
    /// `stores`, reuse unchanged large-file packs without writing them again,
    /// and estimate required disk space per file rather than all-or-nothing.
    #[test]
    fn new_build_folder_bound_before_pack_reuses_previous_release_packs_and_space() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("publish");
        let v1_dir = dir.path().join("game_v1");
        let v2_dir = dir.path().join("game_v2");
        let store_dir = dir.path().join("store");
        std::fs::create_dir_all(&v1_dir)?;
        std::fs::create_dir_all(&v2_dir)?;

        let exe_v1 = dodged_core::game::pe::fixture(&[]);
        let mut exe_v2 = dodged_core::game::pe::fixture(&["KERNEL32.dll"]);
        exe_v2.extend_from_slice(b"patch-v2");
        let big_asset: Vec<u8> = (0u32..(640 * 1024)).map(|i| (i.wrapping_mul(31) & 0xff) as u8).collect();
        let big_asset_2: Vec<u8> = (0u32..(640 * 1024)).map(|i| (i.wrapping_mul(17) & 0xff) as u8).collect();

        std::fs::write(v1_dir.join("Game.exe"), &exe_v1)?;
        std::fs::write(v1_dir.join("asset1.bin"), &big_asset)?;
        std::fs::write(v1_dir.join("asset2.bin"), &big_asset_2)?;

        std::fs::write(v2_dir.join("Game.exe"), &exe_v2)?;
        std::fs::write(v2_dir.join("asset1.bin"), &big_asset)?;
        std::fs::write(v2_dir.join("asset2.bin"), &big_asset_2)?;

        let game = GameKey([9; 32]);
        let (id1, _) = open_folder(&root, &v1_dir)?;
        pack_in(&root, &id1, form(), 1, None, &[store_dir.clone()], None, None)?;
        bind(&root, &id1, game)?;
        let manifest_v1 = stage(&root, &id1, &store_dir, None)?;
        // Simulate an author who forgot the old v1 draft before exporting v2 into a new folder.
        forget(&root, &id1)?;

        // Open v2 in a completely new folder, bind BEFORE packing, then pack with `manifest_v1`.
        let (id2, _) = open_folder(&root, &v2_dir)?;
        let bound = bind(&root, &id2, game)?;
        assert_eq!(bound.game_key, Some(game));
        assert!(bound.manifest.is_none());

        let packed_v2 = pack_in(
            &root,
            &id2,
            form(),
            2,
            Some(manifest_v1),
            &[store_dir.clone()],
            None,
            Some(manifest_v1),
        )?;
        let facts = packed_v2.packed.as_ref().expect("v2 packed");
        assert!(packed_v2.manifest.is_some(), "keep_packed wrote manifest.json");
        assert_eq!(facts.packs, 3);
        assert_eq!(facts.written_packs, 1, "only changed Game.exe pack written");
        assert!(facts.reused >= 2, "both unchanged 640 KiB files reused");

        // Verify per-file `bytes_to_write`: removing 1 pack from `store_dir`
        // still keeps the other unchanged 640 KiB asset out of required bytes.
        let content_v2 = Content::decode_blocks(&std::fs::read(
            draft_dir(&root, &id2)?.join("content.json"),
        )?)?;
        let partial_store = dir.path().join("partial_store");
        std::fs::create_dir_all(&partial_store)?;
        // Copy only one reused asset pack from `store_dir` into `partial_store`.
        let asset1_pack = content_v2
            .packs
            .iter()
            .find(|pack| store_dir.join(format!("{}.pack", hex::encode(pack.blake3))).is_file())
            .expect("reused pack in store_dir");
        let name = format!("{}.pack", hex::encode(asset1_pack.blake3));
        std::fs::copy(store_dir.join(&name), partial_store.join(&name))?;
        let need = bytes_to_write(&v2_dir, Some(&content_v2), &[partial_store.as_path()])?;
        assert!(
            need < (big_asset.len() + big_asset_2.len()) as u64,
            "partial pack reuse must subtract covered files from bytes_to_write (got {need})"
        );
        Ok(())
    }
}
