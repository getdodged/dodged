//! Staging of a package into a PackStore (`stage-list`, `stage-package`):
//! every listed file, pack and the declaration is checked before the first
//! object is written; exact objects go in, the root last. The packs of a
//! content in blocks are files already (`packs` beside `content.json`):
//! they move into the store, which reads each one once to check it.

use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use crate::{ObjectId, ObjectState, PackStore, STAGING_DIR};
use anyhow::{ensure, Context, Result};
use dodged_package::{Content, CuratorList, Manifest, ObjectRef, Package, BLOCKS};
use serde_json::json;

use super::cut::{companion, pack_name};
use super::folder::{check_file, open_publisher_file, publisher_file, read_bounded, DirectoryPins};

/// `stage-list` and `stage-package` of `dodged_net_peer` into `store`.
pub fn stage(store: &PackStore, command: &str, args: &[String]) -> Result<()> {
    match (command, args) {
        ("stage-list", [manifest, list, images @ ..]) => {
            let objects = images
                .iter()
                .map(|path| picture(Path::new(path)))
                .collect::<Result<Vec<_>>>()?;
            let (hash, decoded) = stage_list(
                store,
                &std::fs::read(manifest)?,
                &std::fs::read(list)?,
                &objects,
            )?;
            println!(
                "{}",
                json!({"manifestHash": hash.to_hex().as_str(), "picks": decoded.picks.len(), "labels": decoded.labels.len()})
            );
            Ok(())
        }
        ("stage-package", [manifest, content, root, rest @ ..]) => {
            // The page images close the line: `--image <file>` for each.
            let first = rest.iter().position(|arg| arg == "--image");
            let (rest, images) = rest.split_at(first.unwrap_or(rest.len()));
            let images = images
                .chunks(2)
                .map(|pair| match pair {
                    [flag, image] if flag == "--image" => Ok(PathBuf::from(image)),
                    _ => Err(anyhow::anyhow!("{STAGE_PACKAGE}")),
                })
                .collect::<Result<Vec<_>>>()?;
            let (assets, source) = match rest {
                [] => (None, None),
                [assets] => (Some(assets), None),
                [flag, listing, folder] if flag == "--source" => (None, Some((listing, folder))),
                [assets, flag, listing, folder] if flag == "--source" => {
                    (Some(assets), Some((listing, folder)))
                }
                _ => anyhow::bail!("{STAGE_PACKAGE}"),
            };
            let (hash, notice) = stage_package(
                store,
                Path::new(manifest),
                Path::new(content),
                Path::new(root),
                assets.map(Path::new),
                source.map(|(listing, folder)| (Path::new(listing), Path::new(folder))),
                &images,
            )?;
            // TON stores the same root as uint256: 0x<hex>.
            println!(
                "{}",
                json!({"manifestHash":hash.to_hex().as_str(),"assetNotice":notice})
            );
            Ok(())
        }
        _ => anyhow::bail!(
            "usage: dodged_net_peer [inventory-files <root> <paths.json> | package-native <payload-root> <output-dir> --game-key <hex> (--entrypoint <exe> --version <version> --title <title> | --manifest <template.json>) [--source <source-root>] [--previous <content.json> [--previous-packs <dir>]] | stage-package <manifest.json> <content.json> <payload-root> [original-assets.json] [--source <source.json> <source-root>] [--image <file>]… | stage-list <manifest.json> <list.json> [image…]]"
        ),
    }
}

/// The bytes of picture file `path` (`stage-list`, `stage-package --image`):
/// at most `MAX_IMAGE_BYTES` of a still picture by `dodged_package::image_type`.
fn picture(path: &Path) -> Result<Vec<u8>> {
    use dodged_package::{MAX_PICTURE_PIXELS, MAX_PICTURE_SIDE};
    let bytes = read_bounded(path, dodged_package::MAX_IMAGE_BYTES)?;
    ensure!(
        dodged_package::image_type(&bytes).is_some(),
        "{} is not a still PNG, JPEG or WebP of at most {MAX_PICTURE_SIDE} px a side and {MAX_PICTURE_PIXELS} pixels",
        path.display()
    );
    Ok(bytes)
}

const STAGE_PACKAGE: &str = "usage: stage-package <manifest.json> <content.json> <payload-root> [original-assets.json] [--source <source.json> <source-root>] [--image <file>]…";

/// Puts a checked curator list (protocol §6) into `store`: `objects` (card
/// images, each one of `payload.objects`), `list.json` and the
/// root last, so a store with the root has everything it names. Everything
/// is checked before the first object is written. Returns the `manifestHash`.
pub fn stage_list(
    store: &PackStore,
    manifest: &[u8],
    list: &[u8],
    objects: &[Vec<u8>],
) -> Result<(blake3::Hash, CuratorList)> {
    let parsed = Manifest::decode(manifest)?;
    let payload = parsed.list().context("not a curator-list manifest")?;
    let decoded = parsed.decode_list(list)?;
    for bytes in objects {
        let object = ObjectRef {
            blake3: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        };
        ensure!(
            payload.objects.contains(&object),
            "object {} is not one of payload.objects",
            blake3::Hash::from_bytes(object.blake3)
        );
    }
    for bytes in objects.iter().map(Vec::as_slice).chain([list, manifest]) {
        put(store, blake3::hash(bytes), bytes.len() as u64, bytes)?;
    }
    Ok((blake3::hash(manifest), decoded))
}

/// Puts a checked package v3 into `store`: `content.json`, the declaration,
/// the packs and the files outside packs, streamed from the game folder; a
/// launcher's source listing (`source`: its `content.json` and folder) and
/// its objects too; the images of the page (`images`:
/// their files, every one the page names and no other); the root last, so a
/// store with the root has everything it names. Every file is checked before
/// the first object is written. Returns the `manifestHash` and the notice of
/// the declared originals.
///
/// With `blocks/1` the game folder is not read: the packs lie in `packs`
/// beside `content.json` (`author_blocks` wrote them there) and move into
/// the store; a pack that is not there must be in the store already. Before
/// the first object every pack is found in its size; its BLAKE3 is checked
/// by the store as it takes the pack.
pub fn stage_package(
    store: &PackStore,
    manifest: &Path,
    content: &Path,
    root: &Path,
    assets: Option<&Path>,
    source: Option<(&Path, &Path)>,
    images: &[PathBuf],
) -> Result<(blake3::Hash, Option<dodged_package::AssetNotice>)> {
    stage_package_with_packs(store, manifest, content, root, assets, source, images, None)
}

/// Like [`stage_package`], looking for finished `blocks/1` packs in
/// `packs_dir` when given (for example on another library drive) instead of
/// `packs` beside `content.json`.
#[allow(clippy::too_many_arguments)]
pub fn stage_package_with_packs(
    store: &PackStore,
    manifest: &Path,
    content: &Path,
    root: &Path,
    assets: Option<&Path>,
    source: Option<(&Path, &Path)>,
    images: &[PathBuf],
    packs_dir: Option<&Path>,
) -> Result<(blake3::Hash, Option<dodged_package::AssetNotice>)> {
    let staged =
        package_objects_with_packs(manifest, content, root, assets, source, images, packs_dir)?;
    let held = |hash: &blake3::Hash, size: u64| {
        let id = ObjectId::from_bytes(*hash.as_bytes());
        let complete = |status: crate::ObjectStatus| {
            status.state == ObjectState::Complete && status.size == size
        };
        store.laid_out_for_holds(id, size) || store.status(id).is_ok_and(complete)
    };
    for (hash, size, from) in &staged.objects {
        if let From::Pack(path) = from {
            let lies = std::fs::symlink_metadata(path)
                .is_ok_and(|file| file.is_file() && file.len() == *size);
            let installed_ok = !lies
                && !held(hash, *size)
                && store
                    .open_installed(ObjectId::from_bytes(*hash.as_bytes()), *size)
                    .is_ok();
            ensure!(
                lies || held(hash, *size) || installed_ok,
                "pack {hash} is neither in {} nor in the store",
                path.parent().unwrap_or(path).display()
            );
        }
    }
    // The packs first: one the store refuses stops the staging before any
    // other object of the release is there.
    for (hash, size, from) in &staged.objects {
        if let From::Pack(path) = from {
            if !held(hash, *size) {
                let lies = std::fs::symlink_metadata(path)
                    .is_ok_and(|file| file.is_file() && file.len() == *size);
                if lies {
                    take_pack(store, *hash, *size, path)?;
                } else {
                    let installed =
                        store.open_installed(ObjectId::from_bytes(*hash.as_bytes()), *size)?;
                    put(store, *hash, *size, installed)?;
                }
            }
        }
    }
    for (hash, size, from) in staged.objects {
        if let From::Files(paths) = from {
            put(store, hash, size, ConcatFiles::new(paths))?;
        }
    }
    let hash = blake3::hash(&staged.manifest);
    put(
        store,
        hash,
        staged.manifest.len() as u64,
        staged.manifest.as_slice(),
    )?;
    Ok((hash, staged.asset_notice))
}

/// The sources of a working folder (an offer of a change, protocol §5.5):
/// the listing `listing` and the packs of its tree, from the files of
/// `folder`, each checked before the first is written. A pack `skip` names
/// (the base holds it) is not written.
pub fn stage_tree(
    store: &PackStore,
    listing: &[u8],
    folder: &Path,
    skip: &std::collections::BTreeSet<dodged_package::Hash>,
) -> Result<()> {
    let content = Content::decode(listing)?;
    let mut pins = DirectoryPins::default();
    pins.ancestors(folder)?;
    let folder = folder.canonicalize().context("resolve source root")?;
    let (mut seen, mut objects) = (Default::default(), Vec::new());
    let tree = (&content, Path::new(""), folder.as_path());
    tree_objects(false, tree, None, &mut pins, &mut seen, &mut objects)?;
    for (hash, size, from) in objects {
        if let From::Files(paths) = from {
            if !skip.contains(hash.as_bytes()) {
                put(store, hash, size, ConcatFiles::new(paths))?;
            }
        }
    }
    put(store, blake3::hash(listing), listing.len() as u64, listing)
}

type StagedObject = (blake3::Hash, u64, From);

/// Where the bytes of a staged object are.
enum From {
    /// These files one after another.
    Files(Vec<PathBuf>),
    /// A finished pack of `blocks/1`.
    Pack(PathBuf),
}

/// Moves the finished pack `path` into `store` (and copies it when it lies
/// on another disk): the store takes it from its own `staging` folder,
/// reading it once for its BLAKE3 and its tree.
fn take_pack(store: &PackStore, hash: blake3::Hash, size: u64, path: &Path) -> Result<()> {
    let id = ObjectId::from_bytes(*hash.as_bytes());
    let staging = store.root().join(STAGING_DIR);
    std::fs::create_dir_all(&staging)?;
    let staged = staging.join(pack_name(hash.as_bytes()));
    let moved = std::fs::rename(path, &staged).is_ok();
    if !moved {
        std::fs::copy(path, &staged).context("copy a pack into the store")?;
    }
    let taken = store.adopt(id, size);
    match (&taken, moved) {
        (Ok(()), true) => {
            let _ = std::fs::remove_file(companion(path));
        }
        (Ok(()), false) => {}
        // A refused pack goes back where it lay.
        (Err(_), true) => {
            let _ = std::fs::rename(&staged, path);
        }
        (Err(_), false) => {
            let _ = std::fs::remove_file(&staged);
        }
    }
    let _ = std::fs::remove_dir(&staging);
    taken.map_err(|refusal| anyhow::anyhow!("the store refused pack {hash}: {refusal:?}"))
}

/// What `stage-package` puts, checked before the first object is written.
pub(super) struct StagedPackage {
    pub(super) manifest: Vec<u8>,
    objects: Vec<StagedObject>,
    pub(super) asset_notice: Option<dodged_package::AssetNotice>,
    _pins: DirectoryPins,
}

/// Open one publisher file at a time. Member order is bound by the manifest;
/// `put` checks the complete concatenation again while it is staged.
struct ConcatFiles {
    paths: std::vec::IntoIter<PathBuf>,
    current: Option<File>,
}

impl ConcatFiles {
    fn new(paths: Vec<PathBuf>) -> Self {
        Self {
            paths: paths.into_iter(),
            current: None,
        }
    }
}

impl Read for ConcatFiles {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(file) = &mut self.current {
                let count = file.read(buffer)?;
                if count > 0 {
                    return Ok(count);
                }
                self.current = None;
            }
            let Some(path) = self.paths.next() else {
                return Ok(0);
            };
            self.current = Some(
                open_publisher_file(&path)
                    .map_err(|error| std::io::Error::other(format!("{error:#}")))?,
            );
        }
    }
}

/// Resolve only content-listed publisher files. There is no recursive
/// directory scan and no attempt to locate or read a Steam installation.
#[cfg(test)]
pub(super) fn package_objects(
    manifest_path: &Path,
    content_path: &Path,
    root: &Path,
    assets_path: Option<&Path>,
    source: Option<(&Path, &Path)>,
    images: &[PathBuf],
) -> Result<StagedPackage> {
    package_objects_with_packs(
        manifest_path,
        content_path,
        root,
        assets_path,
        source,
        images,
        None,
    )
}

fn package_objects_with_packs(
    manifest_path: &Path,
    content_path: &Path,
    root: &Path,
    assets_path: Option<&Path>,
    source: Option<(&Path, &Path)>,
    images: &[PathBuf],
    packs_dir: Option<&Path>,
) -> Result<StagedPackage> {
    let mut pins = DirectoryPins::default();
    pins.ancestors(root)?;
    let bytes = read_bounded(manifest_path, dodged_package::MAX_MANIFEST_BYTES)?;
    let manifest = Manifest::decode_verified(blake3::hash(&bytes).as_bytes(), &bytes)?;
    ensure!(
        manifest.game().is_some(),
        "stage-package needs a game manifest"
    );
    for path in [Some(content_path), assets_path].into_iter().flatten() {
        pins.ancestors(
            path.parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
    }
    let content = read_bounded(content_path, dodged_package::MAX_CONTENT_BYTES)?;
    let package = Package::new(manifest, &content)?;
    let root = root.canonicalize().context("resolve payload root")?;
    ensure!(root.is_dir(), "payload root is not a directory");
    let game = package.game();
    let mut objects = vec![(
        blake3::Hash::from_bytes(game.content.blake3),
        game.content.size,
        From::Files(vec![content_path.to_path_buf()]),
    )];
    let mut asset_notice = None;
    if let Some(index) = game.original_assets {
        let path =
            assets_path.context("manifest requires an explicit original-assets.json path")?;
        let declaration = read_bounded(path, dodged_package::MAX_ORIGINAL_ASSETS_BYTES)?;
        let assets = package.decode_original_assets(&declaration)?;
        asset_notice = Some(package.asset_notice(&assets)?);
        objects.push((
            blake3::Hash::from_bytes(index.blake3),
            index.size,
            From::Files(vec![path.to_path_buf()]),
        ));
    } else {
        ensure!(
            assets_path.is_none(),
            "unexpected original assets declaration"
        );
    }
    let mut seen: std::collections::HashSet<_> = objects.iter().map(|object| object.0).collect();
    let blocks = package.manifest.requires(BLOCKS);
    let tree = (&package.content, content_path, root.as_path());
    tree_objects(blocks, tree, packs_dir, &mut pins, &mut seen, &mut objects)?;
    match (package.manifest.source(), source) {
        (Some(reference), Some((listing_path, folder))) => {
            pins.ancestors(
                listing_path
                    .parent()
                    .filter(|path| !path.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?;
            pins.ancestors(folder)?;
            let listing = read_bounded(listing_path, dodged_package::MAX_CONTENT_BYTES)?;
            let sources = package.manifest.decode_source(&listing)?;
            let folder = folder.canonicalize().context("resolve source root")?;
            ensure!(folder.is_dir(), "source root is not a directory");
            // Sources are whole files whatever `requires` says (§4).
            let tree = (&sources, listing_path, folder.as_path());
            tree_objects(false, tree, None, &mut pins, &mut seen, &mut objects)?;
            if seen.insert(blake3::Hash::from_bytes(reference.blake3)) {
                objects.push((
                    blake3::Hash::from_bytes(reference.blake3),
                    reference.size,
                    From::Files(vec![listing_path.to_path_buf()]),
                ));
            }
        }
        (Some(_), None) => anyhow::bail!("the release names sources: give source.json and the source folder"),
        (None, Some(_)) => anyhow::bail!("the release names no sources"),
        (None, None) => {}
    }
    page_objects(
        &package.manifest.page,
        images,
        &mut pins,
        &mut seen,
        &mut objects,
    )?;
    Ok(StagedPackage {
        manifest: bytes,
        objects,
        asset_notice,
        _pins: pins,
    })
}

/// The images of the page (protocol §4: `page.cover`, `header`, `hero`,
/// `screenshots`)
/// from the files `images`: a file the page does not name is refused, and so
/// is a page image without its file — the root would name an object nobody
/// has.
fn page_objects(
    page: &dodged_package::Page,
    images: &[PathBuf],
    pins: &mut DirectoryPins,
    seen: &mut std::collections::HashSet<blake3::Hash>,
    objects: &mut Vec<StagedObject>,
) -> Result<()> {
    let named: Vec<&ObjectRef> = page.images().collect();
    let mut given = std::collections::HashSet::new();
    for path in images {
        pins.ancestors(
            path.parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?;
        let bytes = picture(path)?;
        let hash = blake3::hash(&bytes);
        let size = bytes.len() as u64;
        ensure!(
            named
                .iter()
                .any(|image| image.blake3 == *hash.as_bytes() && image.size == size),
            "{} is not an image of the page",
            path.display()
        );
        given.insert(hash);
        if seen.insert(hash) {
            objects.push((hash, size, From::Files(vec![path.clone()])));
        }
    }
    for image in named {
        let hash = blake3::Hash::from_bytes(image.blake3);
        ensure!(
            given.contains(&hash),
            "the page names image {hash}: give its file (--image)"
        );
    }
    Ok(())
}

/// The packs of one file tree (the payload's `content.json` or a launcher's
/// sources: the content, its listing and its folder). With `blocks/1` they
/// are the files in `packs` beside the listing; in the old form they are
/// streamed from the files of the folder, each checked against its BLAKE3
/// first.
fn tree_objects(
    blocks: bool,
    (content, listing, root): (&Content, &Path, &Path),
    packs_dir: Option<&Path>,
    pins: &mut DirectoryPins,
    seen: &mut std::collections::HashSet<blake3::Hash>,
    objects: &mut Vec<StagedObject>,
) -> Result<()> {
    if blocks {
        let fallback = listing.parent().unwrap_or(Path::new("")).join("packs");
        let packs = packs_dir.unwrap_or(&fallback);
        for pack in &content.packs {
            let hash = blake3::Hash::from_bytes(pack.blake3);
            if seen.insert(hash) {
                let path = packs.join(pack_name(&pack.blake3));
                objects.push((hash, pack.size, From::Pack(path)));
            }
        }
        return Ok(());
    }
    // The files of each pack, in order: its bytes are theirs one after another.
    let mut members = vec![Vec::new(); content.packs.len()];
    for (file, place) in content.files.iter().zip(content.plain_files()?) {
        // A canonical empty file needs no CAS object or publisher input.
        let Some((pack, _)) = place else {
            continue;
        };
        pins.relative_parent(root, &file.path)?;
        let path = publisher_file(root, &file.path)?;
        check_file(&path, ObjectRef::from(file))?;
        members[pack].push((path, ObjectRef::from(file)));
    }
    for (pack, members) in content.packs.iter().zip(members) {
        // A pack that is one file was checked as that file.
        let checked = matches!(members.as_slice(), [(_, file)] if file == pack);
        let paths: Vec<PathBuf> = members.into_iter().map(|(path, _)| path).collect();
        if !checked {
            let mut hash = blake3::Hasher::new();
            let read = std::io::copy(
                &mut ConcatFiles::new(paths.clone()).take(pack.size + 1),
                &mut hash,
            )?;
            ensure!(
                read == pack.size && hash.finalize().as_bytes() == &pack.blake3,
                "publisher transport pack hash/size mismatch: {}",
                blake3::Hash::from_bytes(pack.blake3)
            );
        }
        if seen.insert(blake3::Hash::from_bytes(pack.blake3)) {
            objects.push((
                blake3::Hash::from_bytes(pack.blake3),
                pack.size,
                From::Files(paths),
            ));
        }
    }
    Ok(())
}

/// Writes a staged object in group-aligned 16 MiB ranges; already complete
/// objects are left as they are. A layout beside the role's store copies
/// nothing that store already holds sealed ([`PackStore::laid_out_for_holds`]).
fn put(store: &PackStore, hash: blake3::Hash, size: u64, mut reader: impl Read) -> Result<()> {
    let id = ObjectId::from_bytes(*hash.as_bytes());
    if store.laid_out_for_holds(id, size) {
        return Ok(());
    }
    store.create(id, size)?;
    let mut offset = 0;
    let mut actual = blake3::Hasher::new();
    while offset < size {
        let mut chunk = Vec::new();
        (&mut reader)
            .take((16 << 20).min(size - offset))
            .read_to_end(&mut chunk)?;
        anyhow::ensure!(!chunk.is_empty(), "source shrank while staging");
        actual.update(&chunk);
        store.write_range(id, offset, &chunk)?;
        offset += chunk.len() as u64;
    }
    ensure!(
        reader.read(&mut [0u8; 1])? == 0,
        "source grew while staging"
    );
    ensure!(actual.finalize() == hash, "source changed while staging");
    Ok(())
}
