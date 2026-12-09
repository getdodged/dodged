//! The commands of the page of a game: «Код», «Скачать в папку…» and the
//! working folder — «Мои изменения», «Подтянуть релиз».
//!
//! The objects come through delivery under the root of the release, as the
//! showcase's do, and are entered into the showcase cache once their files
//! were read or written: they leave it by its one rule (policy §7).

use super::folder::{self, FolderView, MergeReport};
use super::history::{self, Diff, End};
use super::history_view::{self, HISTORY_DEPTH};
use super::store::{Folder, Last, NotGiven, NotHere, Saved, SourceFile, SourceText, SourceTree, Store};
use super::Sources;
use crate::catalog::Showcase;
use crate::delivery::Delivery;
use crate::releases::Named;
use anyhow::{anyhow, ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_package::{Content, Hash, Manifest, ObjectRef};
use dodged_sdk_proto::ids::GameKey;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tauri::State;

/// One object of the sources may take this long to come.
pub(super) const OBJECT_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The answer to a release the sources of a page are not shown of.
const NOT_OURS: &str = "Этот релиз не из истории записи.";

/// The release whose sources the page of `game` shows: the one it shows
/// (of a launcher record — its current release by the updater's last pass,
/// `Showcase::launcher_release`), or the one the window names (`release`, hex) when that is it or one of
/// its parents of the same record no deeper than «История» goes, by the
/// roots on this disk ([`ancestor`]). The one rule of «Код», one file and
/// «Скачать в папку…».
pub(super) fn shown(
    showcase: &Showcase,
    game: GameKey,
    release: Option<&str>,
) -> Result<(Hash, Manifest)> {
    let (root, manifest) = showcase
        .shown_release(game)
        .context("страница игры ещё не получена")?;
    let Some(asked) = release.filter(|asked| *asked != hex::encode(root)) else {
        return Ok((root, manifest));
    };
    let asked = folder::parse(asked).map_err(|_| anyhow!(NOT_OURS))?;
    let objects = dodged_net::managed_pack_root()?;
    let extra = showcase.pack_stores();
    let none =
        |_: Hash, _: ObjectSize, _: Hash, _: Duration| -> Result<(), String> { Err(String::new()) };
    let used = |object: &ObjectRef, fetched: bool| {
        showcase.cache_used(object.blake3, object.size, fetched);
    };
    let disk = Store {
        objects: &objects,
        extra: &extra,
        fetch: &none,
        used: &used,
        limit: None,
    };
    Ok((asked, ancestor(&disk, game, &root, &asked)?))
}

/// Release `asked` of record `game` when it is `shown` or one of its parents
/// within [`HISTORY_DEPTH`] by the roots on the disk of `store`: a fork's
/// release, a stranger and a release deeper are refused.
pub(super) fn ancestor(
    store: &Store,
    game: GameKey,
    shown: &Hash,
    asked: &Hash,
) -> Result<Manifest> {
    ensure!(history_view::depth(store, shown, asked).is_some(), NOT_OURS);
    let manifest = folder::root(&store.disk(), asked).map_err(|_| anyhow!(NOT_OURS))?;
    ensure!(manifest.game_key == game.0, NOT_OURS);
    Ok(manifest)
}

/// An error of reading release `root`, older than the one shown: an object
/// of it nobody gave is «Файлы релиза №N сейчас не раздаются.»
fn unserved(
    error: anyhow::Error,
    delivery: &Delivery,
    game: GameKey,
    root: &Hash,
) -> anyhow::Error {
    let fetch = |e: &(dyn std::error::Error + 'static)| {
        e.is::<NotHere>() || e.is::<NotGiven>()
    };
    if !error.chain().any(fetch) {
        return error;
    }
    match history_view::named(delivery, game).get(&hex::encode(root)) {
        Some(&(id, _)) => anyhow!("Файлы релиза №{id} сейчас не раздаются."),
        None => anyhow!("Файлы этого релиза сейчас не раздаются."),
    }
}

/// The last change of each file of a release by the lists of its history.
struct Lasts {
    root: Hash,
    /// The releases of [`history::steps`]: root, parent, of the record.
    releases: Vec<(Hash, Option<Hash>, bool)>,
    /// [`history::last_changes`].
    by_path: HashMap<String, usize>,
    end: End,
}

/// The last ones counted; kept while their history did not stop on a
/// parent missing.
static LASTS: Mutex<Option<Arc<Lasts>>> = Mutex::new(None);

/// [`Lasts`] of `listing` of release `root` of `game`, by the roots and
/// listings on this disk only: never a pack, nothing fetched.
fn lasts(store: &Store, game: GameKey, root: &Hash, listing: &Content) -> Arc<Lasts> {
    {
        let kept = LASTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lasts) = kept.as_ref().filter(|lasts| lasts.root == *root) {
            return lasts.clone();
        }
    }
    let disk = store.disk();
    let read = |at: &Hash| history_view::read(&disk, at);
    let (steps, end) = history::steps(read, root, HISTORY_DEPTH);
    let lasts = Arc::new(Lasts {
        root: *root,
        by_path: history::last_changes(&steps, listing),
        releases: (steps.iter())
            .map(|s| (s.manifest, s.parsed.parent(), s.parsed.game_key == game.0))
            .collect(),
        end,
    });
    if end != End::Missing {
        *LASTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(lasts.clone());
    }
    lasts
}

/// [`tree_view`] with `last` of each file named by `known`; a file older
/// than the history read — «раньше» its last release.
fn tree_with_lasts(root: Hash, listing: &Content, lasts: &Lasts, known: &Named) -> SourceTree {
    let last = |depth: usize, before: bool| {
        let (manifest, parent, own) = lasts.releases[depth];
        let manifest = hex::encode(manifest);
        let named = super::history_view::number(known, &manifest, own);
        Last {
            manifest,
            parent: parent.map(hex::encode),
            depth,
            n: named.map(|named| named.0),
            at: named.map(|named| named.1),
            before,
            other_record: !own,
        }
    };
    let deepest = lasts.releases.len().checked_sub(1);
    let mut tree = tree_view(root, listing);
    tree.partial = lasts.end == End::Missing;
    for file in &mut tree.files {
        file.last = match lasts.by_path.get(&file.path) {
            Some(&depth) => Some(last(depth, false)),
            None => deepest.map(|depth| last(depth, true)),
        };
    }
    tree
}

/// Runs `work` with the store of the role, whose objects come through
/// `delivery` and go into the cache of `showcase`.
fn with_store<T>(
    showcase: &Showcase,
    delivery: &Delivery,
    work: impl FnOnce(&Store) -> Result<T>,
) -> Result<T> {
    store_of(showcase, delivery, None, OBJECT_LIMIT, work)
}

/// [`with_store`] with `limit` for one object; an object that did not come
/// under the root it is of is asked once more under `fallback`.
pub(super) fn store_of<T>(
    showcase: &Showcase,
    delivery: &Delivery,
    fallback: Option<Hash>,
    limit: Duration,
    work: impl FnOnce(&Store) -> Result<T>,
) -> Result<T> {
    let fetch = |hash, size, root: Hash, limit| {
        let first = delivery.fetch_and_wait(hash, size, root, limit);
        match fallback {
            Some(other) if first.is_err() && other != root => {
                delivery.fetch_and_wait(hash, size, other, limit)
            }
            _ => first,
        }
    };
    let used = |object: &ObjectRef, fetched: bool| {
        showcase.cache_used(object.blake3, object.size, fetched);
    };
    let extra = delivery.pack_stores();
    work(&Store {
        objects: &dodged_net::managed_pack_root()?,
        extra: &extra,
        fetch: &fetch,
        used: &used,
        limit: Some(limit),
    })
}

/// The work of «Код» on release `root` of `game`: an object an older release
/// did not get is [`unserved`].
fn on_release<T>(
    showcase: &Showcase,
    delivery: &Delivery,
    game: GameKey,
    root: &Hash,
    work: impl FnOnce(&Store) -> Result<T>,
) -> Result<T> {
    let older = with_sources(showcase, game) != Some(*root);
    with_store(showcase, delivery, work).map_err(|error| match older {
        true => unserved(error, delivery, game, root),
        false => error,
    })
}

/// «Код»: the listing of the sources of the release the page of `game_key`
/// shows, or of `release` (hex) by [`shown`], fetched now; each file with
/// its last change by the history on this disk.
#[tauri::command]
pub async fn sources_tree(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    release: Option<String>,
) -> Result<SourceTree, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let (root, manifest) = shown(&showcase, game_key, release.as_deref())?;
        let known = history_view::named(&delivery, game_key);
        on_release(&showcase, &delivery, game_key, &root, |store| {
            let listing = store.listing(&root, &manifest)?;
            let lasts = lasts(store, game_key, &root, &listing);
            Ok(tree_with_lasts(root, &listing, &lasts, &known))
        })
    })
    .await
}

pub(super) fn tree_view(root: Hash, listing: &Content) -> SourceTree {
    let files = listing.files.iter();
    SourceTree {
        release: hex::encode(root),
        bytes: files.clone().map(|f| f.size).sum(),
        files: files
            .map(|f| SourceFile {
                path: f.path.clone(),
                size: f.size,
                last: None,
            })
            .collect(),
        partial: false,
    }
}

/// One file of the sources of release `release` (hex) of `game_key`, by
/// [`shown`]: only the object it lies in is fetched.
#[tauri::command]
pub async fn sources_file(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    release: String,
    path: String,
) -> Result<SourceText, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let (root, manifest) = shown(&showcase, game_key, Some(&release))?;
        on_release(&showcase, &delivery, game_key, &root, |store| {
            store.text(&root, &store.listing(&root, &manifest)?, &path)
        })
    })
    .await
}

/// «Скачать в папку…»: the sources of release `release` (hex) of `game_key`,
/// by [`shown`], into the folder chosen in the native dialog; the release
/// is the base of the folder. `null` — the dialog was closed.
#[tauri::command]
pub async fn sources_save(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    sources: State<'_, Sources>,
    game_key: GameKey,
    release: String,
) -> Result<Option<Saved>, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    let sources = sources.inner().clone();
    crate::work::blocking(move || {
        let (root, manifest) = shown(&showcase, game_key, Some(&release))?;
        let Some(chosen) = crate::folder_dialog::choose("Папка для исходников", true)? else {
            return Ok(None);
        };
        ensure!(chosen.is_dir(), "выбрана не папка");
        let _saving = folder::Saving::new(root);
        let folder = Folder::new(crate::ton_reads::family().network_id, game_key, &root);
        let saved = on_release(&showcase, &delivery, game_key, &root, |store| {
            let known = super::history_view::named(&delivery, game_key);
            let listing = store.listing(&root, &manifest)?;
            let saved = store.save(&root, &listing, &chosen, &folder, &known)?;
            let dest = std::path::Path::new(&saved.folder);
            history_txt(store, dest, game_key, &root, &known);
            Ok(saved)
        })?;
        let state = dodged_core::Paths::state_dir()?;
        folder::remember(&state, game_key, std::path::Path::new(&saved.folder))?;
        *sources.saved.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(PathBuf::from(&saved.folder));
        Ok::<_, anyhow::Error>(Some(saved))
    })
    .await
}

/// The working folder of `game_key` from the book: none when there is none.
fn working(game_key: GameKey) -> Result<Option<(PathBuf, Folder)>> {
    Ok(folder::working(&dodged_core::Paths::state_dir()?, game_key))
}

/// The card of the working folder of `game_key`: its counts against its
/// base and the newer release the page shows. `null` — no working folder.
#[tauri::command]
pub async fn sources_folder(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
) -> Result<Option<FolderView>, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let Some((path, named)) = working(game_key)? else {
            return Ok(None);
        };
        let shown = with_sources(&showcase, game_key);
        let view = with_store(&showcase, &delivery, |store| {
            let mut view = folder::view(&path, &named, &folder::tip(store, &named.base()?)?)?;
            view.newer = folder::newer(store, &named, shown.as_ref())?.map(hex::encode);
            Ok(view)
        })?;
        Ok::<_, anyhow::Error>(Some(view))
    })
    .await
}

/// «Мои изменения»: the diff of the working folder of `game_key` against
/// its base with its flags; with `path` — that one file of it, whole.
#[tauri::command]
pub async fn sources_changes(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    path: Option<String>,
) -> Result<Diff, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let (folder, named) = working(game_key)?.context("рабочей папки нет")?;
        with_store(&showcase, &delivery, |store| {
            let base = folder::tip(store, &named.base()?)?;
            folder::changes(store, &folder, &base, path.as_deref())
        })
    })
    .await
}

/// «Подтянуть релиз»: the release the page of `game_key` shows, when it is
/// newer than the base, merged into its working folder; a merge cut off is
/// finished first. The base becomes that release.
#[tauri::command]
pub async fn sources_pull(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
) -> Result<MergeReport, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let (folder, _) = working(game_key)?.context("рабочей папки нет")?;
        let shown = with_sources(&showcase, game_key);
        let known = super::history_view::named(&delivery, game_key);
        with_store(&showcase, &delivery, |store| {
            let report = folder::pull(store, &folder, shown.as_ref(), &known)?;
            history_txt(store, &folder, game_key, &folder::parse(&report.base)?, &known);
            Ok(report)
        })
    })
    .await
}

/// `.dodged/history.txt` of `dest`, from release `root` down: with the
/// offers that are «принято», each under the release it came in with
/// ([`super::history_view::accepted_lines`]).
fn history_txt(store: &Store, dest: &std::path::Path, game: GameKey, root: &Hash, known: &Named) {
    let book = super::offers::book(game, known);
    let lines = (book.iter())
        .flat_map(super::history_view::accepted_lines)
        .collect::<Vec<_>>();
    super::history_view::write_history(store, dest, game, root, known, &lines);
}

/// The release the page of `game` shows, when it has sources.
fn with_sources(showcase: &Showcase, game: GameKey) -> Option<Hash> {
    let (root, manifest) = showcase.shown_release(game)?;
    manifest.source().is_some().then_some(root)
}
