//! An offer opened (docs/source-changes-design.md §3, §6, §9, §9а.5–6): its
//! listing comes under the topic of the offers of the game, then only the
//! packs of the files it changed; the receiver keeps its own limits before
//! any pack. The diff against its base is shown with the flags of a game,
//! and the author gets `.dodged/changes/<id>/changes.diff` in the folder of
//! the sources of the record — the diff as text for an AI agent, never the
//! changed files themselves.
//!
//! «Принять» merges the offer into that folder by the one merge of §6 under
//! the guard of §9а.6; the window is `core/propose.rs`.

use super::commands::{store_of, OBJECT_LIMIT};
use super::flags::{analyse, watch_for};
use super::folder::{self, Folder, MergeReport, Side};
use super::history::{
    listing_changes, paths_changed, Diff, Diffs, Opened, Tip, MAX_STEP_BYTES,
};
use super::history_view::depth;
use super::offers::{self, Line};
use super::propose::MAX_NEW_BYTES;
use super::store::{Store, SERVICE};
use crate::catalog::Showcase;
use crate::delivery::Delivery;
use anyhow::{bail, ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::tree::{self, holder, packed};
use dodged_package::diff::{
    each_change, hidden_in_code, Blob, FileDiff, Opaque, Sign, Tree, MAX_DIFF_FILES,
};
use dodged_package::{source_tree, Content, Hash, ObjectRef, MAX_CONTENT_BYTES};
use dodged_sdk_proto::change::{changes_root, Change, Source};
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// `.dodged/changes/<id>/changes.diff`.
const CHANGES: &str = "changes";
const PATCH: &str = "changes.diff";

/// The offer opened last.
static OPENED: LazyLock<Diffs> = LazyLock::new(Diffs::default);

/// An offer with its listing and its base, both checked and within the
/// limits of a receiver.
pub struct Offer {
    pub id: String,
    pub change: Change,
    pub source: Source,
    pub parent: Tip,
    pub listing: Content,
}

impl Offer {
    /// Their side of a merge: the objects are on the disk once opened; the
    /// root names the listing of the offer, the journal of a cut-off merge
    /// names it with the base ([`folder::merge_into`]).
    fn side(&self) -> Side<'_> {
        Side {
            root: self.source.blake3,
            source: &self.listing,
        }
    }
}

/// The listing of `change`, fetched under the topic of the offers of `game`
/// (the caller's store falls back to the base), and its base; what a
/// receiver does not open (§9а.5) is refused before any pack comes.
pub fn fetch(store: &Store, game: GameKey, change: Change) -> Result<Offer> {
    let source = change.source.context("это отзыв, а не предложение")?;
    let parent = change.parent.context("у предложения нет базы")?;
    ensure!(
        source.size <= MAX_CONTENT_BYTES,
        "список файлов предложения больше предела протокола"
    );
    let object = ObjectRef {
        blake3: source.blake3,
        size: source.size,
    };
    let topic = changes_root(&game.0);
    let (_, came) = store.have(&source.blake3, ObjectSize::Exact(source.size), &topic)?;
    let listing = source_tree(&store.read_object(&object)?)?;
    (store.used)(&object, came);
    let parent = folder::tip(store, &parent)?;
    limits(store, &parent.source, &listing)?;
    Ok(Offer {
        id: super::propose::id(&source),
        change,
        source,
        parent,
        listing,
    })
}

/// The limits of a receiver (§9а.5) ([`super::propose::size`]) against
/// the objects on this disk: the base may be any release.
fn limits(store: &Store, parent: &Content, listing: &Content) -> Result<()> {
    let on_disk = |hash: &Hash| store.find_object(hash).is_some();
    let (files, bytes) = super::propose::size(parent, listing, on_disk)?;
    ensure!(
        files <= MAX_DIFF_FILES,
        "предложение меняет больше {MAX_DIFF_FILES} файлов: оно не открывается"
    );
    ensure!(
        bytes <= MAX_NEW_BYTES,
        "в предложении больше {} МиБ новых данных: оно не открывается",
        MAX_NEW_BYTES >> 20
    );
    Ok(())
}

/// The files the offer changed, both sides read and checked, and the
/// objects of the offer it took: every file of the offer must be source
/// text ([`dodged_package::diff::source_text`]).
fn trees(store: &Store, game: GameKey, offer: &Offer) -> Result<(Tree, Tree, BTreeSet<Hash>)> {
    let changes = listing_changes(Some(&offer.parent.source), &offer.listing);
    // The bound of a commit and of «Мои изменения» (22.11): an offer that
    // changes or removes large files the author has is not read whole.
    ensure!(
        changes.bytes <= MAX_STEP_BYTES,
        "изменённых файлов больше {} МиБ: предложение не открывается",
        MAX_STEP_BYTES >> 20
    );
    folder::fetch(store, (&offer.parent).into(), &changes.old)?;
    let packed_parent = packed(&offer.parent.source)?;
    let old = (changes.old.iter())
        .map(|&i| {
            let blob = store.read_blob(&offer.parent.source, &packed_parent, i)?;
            Ok((offer.parent.source.files[i].path.clone(), blob))
        })
        .collect::<Result<Tree>>()?;
    let packed = packed(&offer.listing)?;
    let topic = changes_root(&game.0);
    let mut objects = BTreeSet::from([offer.source.blake3]);
    for &index in &changes.new {
        if let Some((object, _)) = holder(&offer.listing, &packed, index) {
            if objects.insert(object.blake3) {
                let (_, came) =
                    store.have(&object.blake3, ObjectSize::Exact(object.size), &topic)?;
                (store.used)(&object, came);
            }
        }
    }
    let new = (changes.new.iter())
        .map(|&i| {
            let file = &offer.listing.files[i];
            let blob = store.read_blob(&offer.listing, &packed, i)?;
            if !folder::stored_text(store, offer.side(), i, &blob)? {
                bail!(
                    "в предложении файл {} не текст UTF-8: оно не открывается",
                    file.path
                );
            }
            Ok((file.path.clone(), blob))
        })
        .collect::<Result<Tree>>()?;
    Ok((old, new, objects))
}

/// Paths «Принять» does not write.
fn protected_paths(offer: &Offer) -> Vec<String> {
    paths_changed(Some(&offer.parent.source), &offer.listing)
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| folder::protected(path))
        .collect()
}

/// `.dodged/changes/<16 hex of id>/changes.diff`, relative to the folder.
fn patch_relative(id: &str) -> String {
    let short = id.get(..16).unwrap_or(id);
    format!("{SERVICE}/{CHANGES}/{short}/{PATCH}")
}

/// [`patch_relative`] in `folder`.
pub fn patch_path(folder: &Path, id: &str) -> PathBuf {
    tree::join(folder, &patch_relative(id))
}

/// The diff of `old` → `new` as text a person or an AI agent reads: a
/// unified diff of whole lines, each hidden character (a tab is not one)
/// and `⟦` itself written as `⟦U+XXXX⟧`, a file that is not text only named.
pub fn patch(old: &Tree, new: &Tree) -> String {
    let mut out = String::new();
    each_change(old, new, |file| write_file(&mut out, &file, old, new));
    out
}

/// `text` with each hidden character, and `⟦` itself, as `⟦U+XXXX⟧`.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c == '⟦' || hidden_in_code(c) {
            true => drop(write!(out, "⟦U+{:04X}⟧", c as u32)),
            false => out.push(c),
        }
    }
    out
}

/// The lines of a text blob with their ends; none for one that is not text.
fn raw_lines(blob: Option<&Blob>) -> Vec<&str> {
    let text = blob.and_then(Blob::text);
    text.map(|text| text.split_inclusive('\n').collect())
        .unwrap_or_default()
}

fn write_file(out: &mut String, file: &FileDiff, old: &Tree, new: &Tree) {
    use dodged_package::diff::Change as Kind;
    let from = file.from.as_deref().unwrap_or(&file.path);
    let (a, b) = (escaped(from), escaped(&file.path));
    let _ = writeln!(out, "diff --git a/{a} b/{b}");
    match file.change {
        Kind::Added => out.push_str("new file mode 100644\n"),
        Kind::Removed => out.push_str("deleted file mode 100644\n"),
        Kind::Moved => {
            let _ = writeln!(out, "rename from {a}\nrename to {b}");
            return;
        }
        Kind::Changed => {}
    }
    let old_name = match file.change {
        Kind::Added => "/dev/null".to_owned(),
        _ => format!("a/{a}"),
    };
    let new_name = match file.change {
        Kind::Removed => "/dev/null".to_owned(),
        _ => format!("b/{b}"),
    };
    match file.opaque {
        Some(Opaque::Binary) => {
            let _ = writeln!(out, "Binary files {old_name} and {new_name} differ");
            return;
        }
        Some(_) => {
            out.push_str("большой файл, показан не построчно\n");
            return;
        }
        None => {}
    }
    let _ = writeln!(out, "--- {old_name}\n+++ {new_name}");
    let (before, after) = (raw_lines(old.get(from)), raw_lines(new.get(&file.path)));
    for hunk in &file.hunks {
        let _ = writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
        );
        for line in &hunk.lines {
            let (mark, raw) = match line.sign {
                Sign::Remove => ('-', line.old.and_then(|n| before.get(n as usize - 1))),
                Sign::Add => ('+', line.new.and_then(|n| after.get(n as usize - 1))),
                Sign::Context => (' ', line.new.and_then(|n| after.get(n as usize - 1))),
            };
            let raw = raw.copied().unwrap_or_default();
            let body = raw.strip_suffix('\n').unwrap_or(raw);
            let body = body.strip_suffix('\r').unwrap_or(body);
            let _ = writeln!(out, "{mark}{}", escaped(body));
            if !raw.ends_with('\n') {
                out.push_str("\\ No newline at end of file\n");
            }
        }
    }
}

/// The lines `#` of `changes.diff` before its first `diff --git` (git apply
/// and diff tools pass them by): what the offer is and what the launcher
/// counted of it, as the screen shows them.
pub(super) fn header(view: &OfferView) -> String {
    let mut out = format!(
        "# dodged offer {}\n# base {}\n# wallet {}\n# signed {}\n# foreign-base {}\n",
        view.id,
        view.diff.base.as_deref().unwrap_or("-"),
        view.wallet,
        view.signed_at,
        if view.foreign_base { "yes" } else { "no" },
    );
    for path in &view.protected {
        let _ = writeln!(out, "# protected {}", escaped(path));
    }
    for flag in &view.diff.flags.list {
        let place = match (&flag.path, flag.line) {
            (Some(path), Some(line)) => format!(" {}:{line}", escaped(path)),
            (Some(path), None) => format!(" {}", escaped(path)),
            (None, _) => String::new(),
        };
        let _ = writeln!(out, "# flag {}{place}", flag.kind);
    }
    if view.diff.flags.cut {
        out.push_str("# flag-list cut\n");
    }
    out
}

/// Writes `changes.diff` of `view` into `folder`: [`header`], then the diff
/// of `old` → `new`.
fn write_patch(folder: &Path, view: &OfferView, old: &Tree, new: &Tree) -> Result<()> {
    let text = header(view) + &patch(old, new);
    folder::place(folder, &patch_relative(&view.id), text.as_bytes())
}

/// An offer as the screen shows it: its diff against its base with the
/// flags of a game, and what it is.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferView {
    #[serde(flatten)]
    pub diff: Diff,
    pub id: String,
    /// The participant, raw: `0:` and 64 hex.
    pub wallet: String,
    pub signed_at: u64,
    /// Its base is neither the current release of the record nor one of its
    /// parents (§5.5).
    pub foreign_base: bool,
    /// Paths «Принять» does not write (§9а.6).
    pub protected: Vec<String>,
    /// `changes.diff` in the folder of the sources of the record, for an AI
    /// agent; none for anyone but the author.
    pub changes_diff: Option<String>,
}

/// Offer `offer` of `game` opened: its diff, made once and kept for the
/// files of it; with `path` — that one file, whole. Made the first time, it
/// hands `noted` the objects it took; `changes.diff` is written into
/// `folder` whenever it is not there.
pub fn open(
    store: &Store,
    game: GameKey,
    offer: &Offer,
    current: Option<&Hash>,
    folder: Option<&Path>,
    path: Option<&str>,
    noted: impl FnOnce(&BTreeSet<Hash>),
) -> Result<OfferView> {
    let wallet = offer.change.wallet().context("кошелёк предложения")?;
    let base = &offer.parent.manifest;
    let foreign_base = !current.is_some_and(|current| depth(store, current, base).is_some());
    let protected = protected_paths(offer);
    let view_of = |diff: Diff| OfferView {
        diff,
        id: offer.id.clone(),
        wallet: format!("0:{}", hex::encode(wallet)),
        signed_at: offer.change.signed_at,
        foreign_base,
        protected: protected.clone(),
        changes_diff: None,
    };
    let key = (Some(offer.parent.manifest), offer.source.blake3);
    let written = folder.map(|folder| patch_path(folder, &offer.id));
    let diff = OPENED.diff_then(
        key,
        || {
            let (old, new, objects) = trees(store, game, offer)?;
            noted(&objects);
            let (tree, flags) = analyse(&old, &new, watch_for(offer.parent.parsed.kind));
            let parent = Some(hex::encode(offer.parent.manifest));
            let answer = Diff {
                manifest: hex::encode(offer.source.blake3),
                parent: parent.clone(),
                base: parent,
                base_kind: "parent",
                tree,
                flags,
            };
            Ok(Opened { old, new, answer })
        },
        path,
        |opened| match (folder, &written) {
            (Some(folder), Some(at)) if path.is_none() || !at.is_file() => {
                let view = view_of(opened.answer.clone());
                write_patch(folder, &view, &opened.old, &opened.new)
            }
            _ => Ok(()),
        },
    )?;
    Ok(OfferView {
        changes_diff: written
            .filter(|path| path.is_file())
            .map(|path| path.display().to_string()),
        ..view_of(diff)
    })
}

/// The folder of the sources of record `game` that «Принять» writes into:
/// its working folder; else, for a record this launcher published and with
/// `ask`, the folder chosen once in the native dialog. None for anyone else
/// or when the dialog was closed.
pub fn author_folder(
    delivery: &Delivery,
    game: GameKey,
    current: Option<&Hash>,
    ask: bool,
) -> Result<Option<PathBuf>> {
    let state = dodged_core::Paths::state_dir()?;
    if let Some((path, _)) = folder::working(&state, game) {
        return Ok(Some(path));
    }
    if !ask || !delivery.journal_records().contains_key(&game) {
        return Ok(None);
    }
    let Some(chosen) = crate::folder_dialog::choose("Папка исходников игры", true)?
    else {
        return Ok(None);
    };
    ensure!(chosen.is_dir(), "выбрана не папка");
    match Folder::read(&chosen) {
        Ok(named) => {
            ensure!(
                named.is_of(game),
                "в этой папке исходники другой игры или другой сети"
            );
            folder::remember(&state, game, &chosen)?;
        }
        Err(_) => {
            let current = current.context("у записи нет текущего релиза")?;
            folder::adopt(&state, game, &chosen, current)?;
        }
    }
    Ok(Some(chosen))
}

/// An offer opened from the shelves of `game_key`: its diff against its
/// base with the flags; with `path` — that one file, whole. The author gets
/// `changes.diff` in the folder of the sources of the record.
#[tauri::command]
pub async fn change_offer(
    showcase: tauri::State<'_, Showcase>,
    delivery: tauri::State<'_, Delivery>,
    game_key: GameKey,
    line: Line,
    path: Option<String>,
) -> Result<OfferView, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let state = dodged_core::Paths::state_dir()?;
        let network = crate::ton_reads::family().network_id;
        let now = crate::freshness::unix_now();
        let change = offers::find(&state, game_key, network, now, &line)?;
        let current = offers::current(game_key);
        let folder = author_folder(&delivery, game_key, current.as_ref(), path.is_none())?;
        store_of(&showcase, &delivery, change.parent, OBJECT_LIMIT, |store| {
            let offer = fetch(store, game_key, change)?;
            let noted = |objects: &BTreeSet<Hash>| {
                offers::opened(&state, game_key, network, now, &line, objects);
            };
            open(
                store,
                game_key,
                &offer,
                current.as_ref(),
                folder.as_deref(),
                path.as_deref(),
                noted,
            )
        })
    })
    .await
}

/// Verified offer ready for «Принять»: opened and checked whole, its objects
/// are on the disk.
pub struct Accepting {
    pub line: Line,
    /// The offer itself: «Принять» merges it, never one found again.
    pub change: Change,
    pub wallet: [u8; 32],
    pub folder: PathBuf,
}

/// [`Accepting`] of the offer of `line` of `game`; the folder of the record
/// is asked for once when there is none.
pub fn prepare_accept(
    showcase: &Showcase,
    delivery: &Delivery,
    game: GameKey,
    line: Line,
) -> Result<Accepting> {
    let state = dodged_core::Paths::state_dir()?;
    let network = crate::ton_reads::family().network_id;
    let now = crate::freshness::unix_now();
    let change = offers::find(&state, game, network, now, &line)?;
    let wallet = change.wallet().context("кошелёк предложения")?;
    let current = offers::current(game);
    let folder = author_folder(delivery, game, current.as_ref(), true)?
        .context("папка исходников записи не выбрана")?;
    store_of(showcase, delivery, change.parent, OBJECT_LIMIT, |store| {
        let offer = fetch(store, game, change.clone())?;
        let (_, _, objects) = trees(store, game, &offer)?;
        offers::opened(&state, game, network, now, &line, &objects);
        Ok(Accepting {
            line,
            change,
            wallet,
            folder,
        })
    })
}

/// «Принять» after its window: the offer merged into the folder of `what`,
/// its wallet marked «В участники», its objects out of the role's store.
pub fn accept(
    showcase: &Showcase,
    delivery: &Delivery,
    game: GameKey,
    what: &Accepting,
) -> Result<MergeReport> {
    let state = dodged_core::Paths::state_dir()?;
    let change = what.change.clone();
    let report = store_of(showcase, delivery, change.parent, OBJECT_LIMIT, |store| {
        merge(store, game, change, &what.folder)
    })?;
    let network = crate::ton_reads::family().network_id;
    let now = crate::freshness::unix_now();
    delivery.remove_objects(&accepted(&state, game, network, now, what));
    Ok(report)
}

/// The book after the merge of `what`: its wallet «В участники», the objects
/// of its offer answered to leave the role's store. The folder is merged
/// already, so nothing here fails «Принять»: an offer the book replaced or
/// dropped meanwhile only has no objects to give back.
fn accepted(state: &Path, game: GameKey, network: i32, now: u64, what: &Accepting) -> Vec<Hash> {
    if let Err(error) = offers::member(state, game, &what.wallet) {
        eprintln!("member not marked: {error:#}");
    }
    offers::taken(state, game, network, now, &what.line)
}

/// The merge of «Принять»: offer `change` into `folder`, its base the base
/// of the offer; the base of the folder stays (§6).
pub fn merge(store: &Store, game: GameKey, change: Change, folder: &Path) -> Result<MergeReport> {
    let offer = fetch(store, game, change)?;
    trees(store, game, &offer)?;
    let label = format!("change {}", &offer.id[..8]);
    folder::accept(store, folder, (&offer.parent).into(), offer.side(), &label)
}

#[cfg(test)]
mod tests;
