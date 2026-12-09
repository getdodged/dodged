//! «История» of the page of a game: the releases with sources as commits,
//! from the release the page shows down its `payload.parent`, and one of
//! them opened as its diff against its parent.
//!
//! Of an ancestor only its root and the listing of its sources are read —
//! never its packs; a diff reads the files that differ. Only the release the
//! page shows and the ancestors its roots on this disk name can be asked
//! for: the window never makes the launcher fetch a hash of its choosing.
//!
//! A commit is named «№N» with its date by the proven reads of the record:
//! the releases the book of releases saw current ([`releases::Named`]) and
//! the current one of a read now; a release no read named has neither — its
//! root says nothing proven about them.

use super::commands::{self, store_of, OBJECT_LIMIT};
use super::flags::watch_for;
use super::folder;
use super::history::{self, chain, Diff, Diffs, End, Kind, Stats, Tip};
use super::offers;
use super::store::Store;
use crate::catalog::Showcase;
use crate::delivery::Delivery;
use crate::releases::{self, Named};
use crate::ton_reads::{self, Freshness};
use anyhow::{ensure, Context, Result};
use dodged_package::{Content, Hash};
use dodged_sdk_proto::ids::GameKey;
use serde::Serialize;
use std::sync::LazyLock;
use std::time::Duration;
use tauri::State;

/// Commits read by one call; «Показать ещё» reads the next ones.
pub const HISTORY_PAGE: usize = 32;
/// Commits below the shown release the history goes at most.
pub const HISTORY_DEPTH: usize = 256;
/// Characters of a version shown.
const VERSION_CHARS: usize = 40;
/// A root or a listing of an ancestor may take this long to come.
const PEEK_LIMIT: Duration = Duration::from_secs(100);

/// The commit opened last.
static OPENED: LazyLock<Diffs> = LazyLock::new(Diffs::default);

/// One page of «История».
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceHistory {
    /// The root of the release the page shows, hex.
    pub release: String,
    pub commits: Vec<Commit>,
    /// The commit to read next, hex: «Показать ещё», or «Повторить» when
    /// `end` is `missing`.
    pub next: Option<String>,
    /// Why the history ends here: `first` — the last commit names no
    /// parent; `noSources` — its parent has no sources; `missing` — its
    /// parent did not come; `depth` — [`HISTORY_DEPTH`] reached.
    pub end: Option<&'static str>,
}

/// A release with sources.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub manifest: String,
    pub parent: Option<String>,
    /// `manifest.version`, cleaned and cut; empty when the text filter
    /// refuses it.
    pub version: String,
    /// Files that differ from the parent, by the listings; every file of a
    /// commit without a parent with sources; none while the parent did not
    /// come.
    pub files: Option<usize>,
    /// Published by another record: a fork's release under this one.
    pub other_record: bool,
    /// Its number in the record and its `activationAt`, when a proven read
    /// of the record named it current.
    pub release_id: Option<u32>,
    pub activation_at: Option<u32>,
    /// The numbers of its diff once it was opened; never counted here.
    pub stats: Option<Stats>,
}

/// The releases of `game` the book saw current, with the current one of a
/// proven read now (none while the record does not read).
pub(super) fn named(delivery: &Delivery, game: GameKey) -> Named {
    let mut known = delivery.named_releases(game);
    let read = ton_reads::configured(game, Freshness::Display).ok();
    known.extend(read.as_ref().and_then(releases::Read::named));
    known
}

/// The number and `activationAt` of release `manifest` (hex) by `known`,
/// the releases of its record: a fork's release (`own` false) is of
/// another record and has none.
pub(super) fn number(known: &Named, manifest: &str, own: bool) -> Option<(u32, u32)> {
    known.get(manifest).filter(|_| own).copied()
}

/// Names the commits of `history` by [`number`].
fn name(history: &mut SourceHistory, known: &Named) {
    for commit in &mut history.commits {
        let named = number(known, &commit.manifest, !commit.other_record);
        (commit.release_id, commit.activation_at) = (named.map(|n| n.0), named.map(|n| n.1));
    }
}

/// How deep below `shown` commit `hash` lies by the roots on this disk:
/// none when it is not in the history. The window names only these.
pub(super) fn depth(store: &Store, shown: &Hash, hash: &Hash) -> Option<usize> {
    depth_by(&store.disk(), shown, hash)
}

/// How deep below `shown` release `hash` lies by the roots `store` reads,
/// at most [`HISTORY_DEPTH`]: 0 — itself, none — not below it. The one rule
/// of «X is an ancestor of Y».
pub(super) fn depth_by(store: &Store, shown: &Hash, hash: &Hash) -> Option<usize> {
    if hash == shown {
        return Some(0);
    }
    let parents = |at: &Hash| (at != hash).then(|| folder::parent(store, at)).flatten();
    let chain = chain(parents, shown, HISTORY_DEPTH);
    chain.iter().position(|at| at == hash).map(|at| at + 1)
}

/// Release `hash` with its listing, both checked and entered as used; none
/// when it has no sources.
pub(super) fn read(store: &Store, hash: &Hash) -> Result<Option<Tip>> {
    let parsed = folder::root(store, hash)?;
    folder::tip_of_root(store, hash, parsed)
}

/// The key of the numbers of commit `manifest` against `base`; against
/// nothing — against itself.
fn key(base: Option<Hash>, manifest: Hash) -> (Hash, Hash) {
    (base.unwrap_or(manifest), manifest)
}

/// The paths that differ between two listings; against none, every one.
fn changed(old: Option<&Content>, new: &Content) -> usize {
    history::paths_changed(old, new).len()
}

fn version(text: &str) -> String {
    let text = dodged_sdk_proto::text::clean(text);
    if dodged_sdk_proto::text::spam(&text).is_some() {
        return String::new();
    }
    text.chars().take(VERSION_CHARS).collect()
}

/// A page of the history of `game` whose page shows `shown`: from `from`
/// (a commit of it, the shown release by default), at most
/// [`HISTORY_PAGE`] commits.
pub fn page(
    store: &Store,
    game: GameKey,
    shown: &Hash,
    from: Option<&Hash>,
) -> Result<SourceHistory> {
    let from = from.unwrap_or(shown);
    let below = depth(store, shown, from).context("этого изменения нет в истории игры")?;
    let mut out = SourceHistory {
        release: hex::encode(shown),
        commits: Vec::new(),
        next: None,
        end: None,
    };
    let mut seen = Vec::new();
    let mut at = match read(store, from) {
        Ok(Some(tip)) => tip,
        Ok(None) => {
            return Ok(SourceHistory {
                end: Some(End::NoSources.word()),
                ..out
            })
        }
        Err(_) => {
            out.next = Some(hex::encode(from));
            out.end = Some(End::Missing.word());
            return Ok(out);
        }
    };
    loop {
        seen.push(at.manifest);
        let mut commit = Commit {
            manifest: hex::encode(at.manifest),
            parent: at.parsed.parent().map(hex::encode),
            version: version(&at.parsed.version),
            files: None,
            other_record: at.parsed.game_key != game.0,
            release_id: None,
            activation_at: None,
            stats: None,
        };
        let parent = at.parsed.parent();
        let Some(parent) = parent.filter(|p| !seen.contains(p)) else {
            // No parent, or a cycle: the history ends on this commit.
            commit.files = Some(changed(None, &at.source));
            commit.stats = OPENED.known(key(None, at.manifest));
            out.end = parent.is_none().then_some(End::First.word());
            out.commits.push(commit);
            return Ok(out);
        };
        if below + seen.len() > HISTORY_DEPTH {
            out.commits.push(commit);
            out.end = Some(End::Depth.word());
            return Ok(out);
        }
        let Ok(next) = read(store, &parent) else {
            out.commits.push(commit);
            out.next = Some(hex::encode(parent));
            out.end = Some(End::Missing.word());
            return Ok(out);
        };
        let Some(next) = next else {
            commit.files = Some(changed(None, &at.source));
            commit.stats = OPENED.known(key(None, at.manifest));
            out.commits.push(commit);
            out.end = Some(End::NoSources.word());
            return Ok(out);
        };
        commit.files = Some(changed(Some(&next.source), &at.source));
        commit.stats = OPENED.known(key(Some(parent), at.manifest));
        out.commits.push(commit);
        if out.commits.len() >= HISTORY_PAGE {
            out.next = Some(hex::encode(parent));
            return Ok(out);
        }
        at = next;
    }
}

/// Commit `manifest` of the history of the release `shown` against `base`,
/// one of its parents by the roots on this disk, by default its parent
/// (against nothing without a parent with sources), with the flags of a
/// game; with `path` — that one file of it, whole.
pub fn commit_diff(
    store: &Store,
    shown: &Hash,
    manifest: &Hash,
    base: Option<&Hash>,
    path: Option<&str>,
) -> Result<Diff> {
    ensure!(
        depth(store, shown, manifest).is_some(),
        "этого изменения нет в истории игры"
    );
    if let Some(base) = base {
        ensure!(
            depth(store, manifest, base).is_some_and(|d| d > 0),
            "Сравнить можно только с более ранним релизом этой истории."
        );
    }
    let new = read(store, manifest)?.context("у этого релиза нет исходников")?;
    let old = match base.copied().or(new.parsed.parent()) {
        Some(parent) => read(store, &parent).context("исходники родителя не получены")?,
        None => None,
    };
    let base = old.as_ref().map(|old| old.manifest);
    let kind = if old.is_some() { "parent" } else { "none" };
    let diff = OPENED.diff(
        (base, *manifest),
        || history::open(store, watch_for(new.parsed.kind), old.as_ref(), &new, kind),
        path,
    )?;
    if path.is_none() {
        let tree = &diff.tree;
        let stats = Stats {
            files: tree.total,
            added: tree.added,
            removed: tree.removed,
            flags: diff.flags.total(),
        };
        OPENED.stats(key(base, *manifest), || Some(stats));
    }
    Ok(diff)
}

fn shown(showcase: &Showcase, game: GameKey) -> Result<Hash> {
    Ok(commands::shown(showcase, game, None)?.0)
}

fn hash(text: &str) -> Result<Hash> {
    folder::parse(text).context("не хеш релиза")
}

/// «История»: a page of the commits of the release the page of `game_key`
/// shows; `from` — the `next` of the page before.
#[tauri::command]
pub async fn sources_history(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    from: Option<String>,
) -> Result<SourceHistory, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let root = shown(&showcase, game_key)?;
        let from = from.as_deref().map(hash).transpose()?;
        let mut history = store_of(&showcase, &delivery, Some(root), PEEK_LIMIT, |store| {
            page(store, game_key, &root, from.as_ref())
        })?;
        name(&mut history, &named(&delivery, game_key));
        Ok::<_, anyhow::Error>(history)
    })
    .await
}

/// A line of «Вошли в релиз»: an offer of the book that came in with the
/// release opened ([`offers::Row::accepted_in`]).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Included {
    pub id: String,
    pub wallet: String,
    pub wallet_shown: String,
    pub author: bool,
}

/// A commit opened: its diff and the offers that came in with it.
#[derive(Debug, Serialize)]
pub struct CommitDiff {
    #[serde(flatten)]
    pub diff: Diff,
    pub offers: Vec<Included>,
}

/// The lines of «Участники» of `book` that came in with release `manifest`,
/// numbered by `known`: none for a release without a number. Only the
/// author puts a wallet there; a line of «Оплатившие» or «Прочие» may be a
/// copy signed back-dated, so it is credited nowhere.
pub fn included(book: &offers::Shelves, known: &Named, manifest: &Hash) -> Vec<Included> {
    let Some(&(n, _)) = known.get(&hex::encode(manifest)) else {
        return Vec::new();
    };
    (book.members.iter())
        .filter(|row| row.accepted_in == Some(n))
        .map(|row| Included {
            id: row.id.clone(),
            wallet: row.wallet.clone(),
            wallet_shown: row.wallet_shown.clone(),
            author: row.author,
        })
        .collect()
}

/// The `accepted` lines of `history.txt`: id, wallet and release number of
/// each line of «Участники» that is «принято», by the rule of [`included`].
pub fn accepted_lines(book: &offers::Shelves) -> Vec<(String, String, u32)> {
    (book.members.iter())
        .filter_map(|row| Some((row.id.clone(), row.wallet.clone(), row.accepted_in?)))
        .collect()
}

/// A commit of «История» opened: its diff against `base`, one of its
/// parents (by default its parent), with its flags and the offers of the
/// book on this disk that came in with it; with `path` — that one file of
/// it, whole.
#[tauri::command]
pub async fn sources_diff(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    manifest: String,
    base: Option<String>,
    path: Option<String>,
) -> Result<CommitDiff, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let root = shown(&showcase, game_key)?;
        let manifest = hash(&manifest)?;
        let base = base.as_deref().map(hash).transpose()?;
        let diff = store_of(&showcase, &delivery, Some(root), OBJECT_LIMIT, |store| {
            commit_diff(store, &root, &manifest, base.as_ref(), path.as_deref())
        })?;
        let mut offers = Vec::new();
        if path.is_none() {
            let known = named(&delivery, game_key);
            if let Ok(book) = offers::book(game_key, &known) {
                offers = included(&book, &known, &manifest);
            }
        }
        Ok::<_, anyhow::Error>(CommitDiff { diff, offers })
    })
    .await
}

/// A release that changed a file.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileCommit {
    pub manifest: String,
    pub parent: Option<String>,
    pub hash8: String,
    /// Its number and `activationAt`, as a commit of «История» has them.
    pub n: Option<u32>,
    pub activation_at: Option<u32>,
    pub version: String,
    pub kind: Kind,
    /// Published by another record: keeps no number.
    pub other_record: bool,
}

/// «История файла».
#[derive(Debug, Serialize)]
pub struct FileHistory {
    pub rows: Vec<FileCommit>,
    /// `first`, `missing` or `depth`, as «История» ([`history::End::word`]).
    pub end: &'static str,
}

/// The releases from `shown` down its parents that changed `path`, newest
/// first, by [`history::steps`], numbered by `known` ([`number`]); a move
/// is the path removed or added.
pub fn file_history(
    store: &Store,
    game: GameKey,
    known: &Named,
    shown: &Hash,
    path: &str,
) -> FileHistory {
    let (steps, end) = history::steps(|at| read(store, at), shown, HISTORY_DEPTH);
    let rows = steps.iter().filter_map(|step| {
        let kind = step.changed.iter().find(|(p, _)| p == path)?.1;
        let manifest = hex::encode(step.manifest);
        let own = step.parsed.game_key == game.0;
        let named = number(known, &manifest, own);
        Some(FileCommit {
            hash8: manifest[..8].to_owned(),
            parent: step.parsed.parent().map(hex::encode),
            n: named.map(|n| n.0),
            activation_at: named.map(|n| n.1),
            version: version(&step.parsed.version),
            kind,
            other_record: !own,
            manifest,
        })
    });
    FileHistory {
        rows: rows.collect(),
        end: end.word(),
    }
}

/// `.dodged/history.txt`: the releases of a folder's history for an AI agent.
const HISTORY_TXT: &str = "history.txt";
/// Paths of one release `.dodged/history.txt` names; the rest are counted.
const TXT_PATHS: usize = 200;

/// `YYYY-MM-DD` of Unix seconds, UTC.
fn iso(at: u64) -> String {
    let date = crate::freshness::date(at);
    let mut parts = date.split('.');
    let (day, month, year) = (parts.next(), parts.next(), parts.next());
    format!(
        "{}-{}-{}",
        year.unwrap_or("?"),
        month.unwrap_or("?"),
        day.unwrap_or("?")
    )
}

/// The text of `.dodged/history.txt`, ASCII, newest first: each release of
/// `steps` with its number and date by `known` (its own record only), the
/// paths it changed, and the `accepted` offers — (id, wallet, number) of the
/// book's lines — under the release of that number they came in with
/// ([`offers::accepted_in`]).
pub fn history_text(
    steps: &[history::Step],
    end: history::End,
    game: GameKey,
    known: &Named,
    accepted: &[(String, String, u32)],
    now: u64,
) -> String {
    let mut out = format!(
        "# DODGED release history, newest first. Written {}.\n",
        iso(now)
    );
    for step in steps {
        let manifest = hex::encode(step.manifest);
        let named = number(known, &manifest, step.parsed.game_key == game.0);
        let (n, at) = match named {
            Some((id, at)) => (id.to_string(), iso(u64::from(at))),
            None => ("?".to_owned(), "?".to_owned()),
        };
        out += &format!("release {n} {manifest} {at}\n");
        for (path, kind) in step.changed.iter().take(TXT_PATHS) {
            // A path is ASCII here: the rest of it is escaped as JSON does.
            let path: String = path.escape_default().collect();
            out += &format!("  {} {path}\n", kind.word());
        }
        if step.changed.len() > TXT_PATHS {
            out += &format!("  ... {} more\n", step.changed.len() - TXT_PATHS);
        }
        let number = named.map(|(id, _)| id);
        for (id, wallet, _) in accepted.iter().filter(|a| number == Some(a.2)) {
            out += &format!("  accepted {id} wallet {wallet}\n");
        }
    }
    out += match end {
        history::End::First => "end: first release with sources\n",
        history::End::Missing => "end: not received further\n",
        history::End::Depth => "end: not shown deeper\n",
        // Not from `steps`: kept for a whole match.
        history::End::NoSources => "end: the parent release has no sources\n",
    };
    out
}

/// `.dodged/history.txt` of folder `dest`, whole, from release `root` down its
/// parents: after «Скачать в папку…» and «Подтянуть релиз». A failure is
/// only written down.
pub fn write_history(
    store: &Store,
    dest: &std::path::Path,
    game: GameKey,
    root: &Hash,
    known: &Named,
    accepted: &[(String, String, u32)],
) {
    let peek = Store {
        limit: store.limit.map(|limit| limit.min(PEEK_LIMIT)),
        ..*store
    };
    let (steps, end) = history::steps(|at| read(&peek, at), root, HISTORY_DEPTH);
    let now = crate::freshness::unix_now();
    let text = history_text(&steps, end, game, known, accepted, now);
    let path = format!("{}/{HISTORY_TXT}", super::store::SERVICE);
    if let Err(error) = folder::place(dest, &path, text.as_bytes()) {
        eprintln!("sources history.txt not written: {error:#}");
    }
}

/// «История файла»: the releases of the history of the page of `game_key`
/// that changed `path`.
#[tauri::command]
pub async fn sources_file_history(
    showcase: State<'_, Showcase>,
    delivery: State<'_, Delivery>,
    game_key: GameKey,
    path: String,
) -> Result<FileHistory, String> {
    let (showcase, delivery) = (showcase.inner().clone(), delivery.inner().clone());
    crate::work::blocking(move || {
        let root = shown(&showcase, game_key)?;
        let known = named(&delivery, game_key);
        store_of(&showcase, &delivery, Some(root), PEEK_LIMIT, |store| {
            Ok(file_history(store, game_key, &known, &root, &path))
        })
    })
    .await
}

#[cfg(test)]
mod tests;
