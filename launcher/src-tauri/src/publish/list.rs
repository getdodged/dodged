//! A curator's list (protocol §6; policy §6, §8): the collection is the
//! curator's favorites and the games marked «flagged», as they
//! stand at the press of «Опубликовать подборку» → `list.json` and its root
//! (`dodged_net::package::author_list`) → the role's store → `Publish` by the
//! wizard's path. Its draft is a wizard draft without a folder: the name of
//! the collection and its record. Nothing here signs or reads TON: the reads
//! are passed in.
//!
//! - One text is typed, the name: it passes the text filter or nothing is
//!   built (`name`). A card takes its title and its cover from the page of
//!   its game that the showcase holds; no note is ever written. The covers
//!   lie in the release of the list (`payload.objects`), one root for the
//!   whole collection; one the role's store does not hold is left out
//!   (`seal`).
//! - A press replaces the picks and the marks `unacceptable` of the published
//!   list and nothing else: every other label — the verdicts on launcher
//!   versions the page «Лаунчер» puts — stays as it is (`compose`). So a
//!   published list that is not in the role's store is not replaced
//!   (`published`).
//! - A vote on a launcher version (`vote`) is the other way round: it
//!   replaces one verdict and keeps the picks, the marks and every other
//!   label as they are. Both go through `seal`, `stage` and `release`.
//! - The draft keeps the games of the list in TON as the last read found
//!   them and whether the launcher's wallet signs it (`Shown`): once it
//!   does, each favorite and mark publishes itself through the queue
//!   (`queue`), and the page counts what still waits (`status`).

use super::draft::{self, load, save, update, Draft};
use crate::catalog::{check_curator, BoardOffer};
use crate::releases::Read;
use anyhow::{ensure, Context, Result};
use dodged_net::package::{author_list, ListPage};
use dodged_package::{
    CuratorList, Hash, Label, Manifest, ObjectRef, Pick, LABELS, MAX_MANIFEST_BYTES,
};
use dodged_sdk_proto::ids::{self, GameKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The name of a collection is at most this many characters.
const NAME_CHARS: usize = 32;

/// The list part of a draft.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ListDraft {
    /// The name of the collection (`page.title`), as typed at the last press.
    #[serde(default)]
    pub(super) name: String,
    /// The list the draft's `manifest` names.
    #[serde(default)]
    pub(super) sealed: Option<Sealed>,
    /// The record as its last read found it: none before its first list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) shown: Option<Shown>,
}

/// The games of a collection by GameKey: its picks and its marks.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Games {
    picks: BTreeSet<String>,
    marks: BTreeSet<String>,
}

impl Games {
    /// The games of a published list.
    pub(super) fn of(list: &CuratorList) -> Self {
        let hex = |hash: &Hash| GameKey(*hash).to_hex();
        let marks = list.labels.iter().filter(|label| marks_game(label));
        Self {
            picks: list.picks.iter().map(|pick| hex(&pick.game)).collect(),
            marks: marks.map(|label| hex(&label.target)).collect(),
        }
    }

    /// The games a press would publish of `favorites` (only those launched on
    /// or published from this computer) and `marks` (marks require no launch).
    pub(super) fn local(
        favorites: &BTreeSet<String>,
        launched: &BTreeSet<String>,
        marks: &BTreeSet<String>,
    ) -> Self {
        Self {
            picks: eligible_picks(favorites, launched)
                .iter()
                .map(GameKey::to_hex)
                .collect(),
            marks: records(marks).iter().map(GameKey::to_hex).collect(),
        }
    }

    /// How many games come or go between `self` and `other`.
    pub(super) fn changes(&self, other: &Games) -> usize {
        let picks = self.picks.symmetric_difference(&other.picks).count();
        picks + self.marks.symmetric_difference(&other.marks).count()
    }
}

/// The published list of the record as its last read found it, and whether
/// the launcher's wallet was its publisher then.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Shown {
    pub(super) games: Games,
    pub(super) own: bool,
}

/// The collection of this computer against the one in TON (policy §6).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Publication {
    Published,
    /// A `Publish` is asked in its window, or sent and not in TON yet.
    Publishing,
    /// `Collection::changes` wait on this computer.
    #[default]
    Unpublished,
}

/// A built list: `manifest.json` and `list.json`, their exact bytes (compact
/// JSON).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Sealed {
    manifest: String,
    list: String,
}

/// The list of a draft as the wizard's view of drafts carries it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListView {
    pub name: String,
}

pub(super) fn view(list: &ListDraft) -> ListView {
    ListView {
        name: list.name.clone(),
    }
}

/// A list as its record shows it: the name of its page and the list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Published {
    pub(super) name: String,
    pub(super) list: CuratorList,
}

/// What `seal` builds: the list `next` under `name` over the published one
/// (`old`) of the record of `read`, with the covers of its cards the role's
/// stores (or local game drafts) hold.
pub(super) struct Sealing<'a> {
    pub(super) name: &'a str,
    pub(super) next: &'a CuratorList,
    pub(super) old: Option<&'a Published>,
    pub(super) read: &'a Read,
    pub(super) store: &'a Path,
    pub(super) cover_stores: &'a [PathBuf],
}

/// What a press builds its list of: the record read a moment ago, the
/// role's store with the published list, all stores that may hold card covers,
/// and the favorites and the marks as they stand now.
pub(super) struct Press<'a> {
    pub(super) read: &'a Read,
    pub(super) store: &'a Path,
    pub(super) cover_stores: &'a [PathBuf],
    pub(super) favorites: &'a BTreeSet<String>,
    pub(super) launched: &'a BTreeSet<String>,
    pub(super) marks: &'a BTreeSet<String>,
}

/// What a press did short of its answer: the step and, while the record is
/// waited for, why. The answer of a vote of the page «Лаунчер» as well.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pressed {
    pub step: Step,
    /// Why the record is still waited for.
    pub note: Option<String>,
    /// `ton://transfer` of the `Publish`, when the publisher of the curator
    /// record is not the launcher's wallet: it is signed on that device.
    pub sign_link: Option<String>,
}

impl Pressed {
    pub(super) fn of(step: Step) -> Self {
        Self {
            step,
            note: None,
            sign_link: None,
        }
    }
}

/// The curator record a press needs (or what was built on it) — or the step
/// before it that the press took instead.
pub(super) enum Curator<T> {
    Ready(T),
    Not(Pressed),
}

/// What a press of «Опубликовать подборку» did.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// `Register` of the curator record was sent: press again (the page does
    /// it by itself) once the record shows in TON.
    Registered,
    /// The record has not shown yet.
    Waiting,
    /// `Publish` of the list was sent.
    Published,
    /// `Propose` of the record was sent to the Board: the place shows after
    /// the next read of the Board.
    Placed,
}

/// «Подборка» as its page shows it.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub name: String,
    /// The launched favorites that are records of TON, and the marked games:
    /// what a press publishes.
    pub picks: usize,
    /// Favorites that are records of TON but have not been launched yet
    /// (kept as personal bookmarks, excluded from published curator picks).
    pub skipped_unlaunched: usize,
    pub marks: usize,
    /// `dodged://<network>/<GameKey>` of the curator record, once it is known.
    pub link: Option<String>,
    /// A `Register` was sent and its record is not found yet.
    pub registering: bool,
    pub step: Option<Step>,
    /// Why the record is still waited for.
    pub note: Option<String>,
    /// `ton://transfer` of the `Publish` to sign on the publisher's device.
    pub sign_link: Option<String>,
    /// «Доска кураторов» for the record as the showcase read it last
    /// (`Showcase::board_offer`); none before the Board was read.
    pub place: Option<BoardOffer>,
    /// The collection of this computer against the one in TON.
    pub publication: Publication,
    /// Games that come or go with the next `Publish`.
    pub changes: usize,
    /// A favorite or a mark publishes itself: the list is in TON and its
    /// publisher is the launcher's wallet. Otherwise the changes wait for
    /// the button.
    pub auto: bool,
}

fn short(hex: &str) -> &str {
    hex.get(..8).unwrap_or(hex)
}

/// The name of a collection as it is published: trimmed, not empty, within
/// [`NAME_CHARS`] and through the text filter (policy §6) — the one text a
/// curator writes to other people.
pub(super) fn name(typed: &str) -> Result<String> {
    let name = typed.trim();
    ensure!(
        !name.is_empty(),
        "Назовите подборку: это имя увидят те, кто на вас подпишется."
    );
    ensure!(
        name.chars().count() <= NAME_CHARS,
        "Имя подборки — не длиннее {NAME_CHARS} знаков."
    );
    ensure!(
        crate::catalog::fails(name).is_none(),
        "Имя подборки похоже на ссылку, контакт или рекламу: лаунчер не публикует и не показывает такой текст. Выберите другое имя."
    );
    Ok(name.to_owned())
}

/// The records of TON among `ids`: a favorite of the mock-up catalogue is
/// named by a word and never goes into a list.
pub(super) fn records(ids: &BTreeSet<String>) -> Vec<GameKey> {
    let keys = ids.iter().filter(|id| id.len() == 64);
    keys.filter_map(|id| GameKey::from_hex(id)).collect()
}

/// Favorites eligible to enter a curator's published picks: records of TON
/// that have been launched on (or published from) this computer.
pub(super) fn eligible_picks(
    favorites: &BTreeSet<String>,
    launched: &BTreeSet<String>,
) -> Vec<GameKey> {
    records(favorites)
        .into_iter()
        .filter(|game| launched.contains(&game.to_hex()))
        .collect()
}

/// A mark `unacceptable` on a whole record: the only label a press writes.
fn marks_game(label: &Label) -> bool {
    label.val == LABELS[0] && label.rel.is_none()
}

/// The list a press publishes over `published`: the favorites as picks with
/// the titles and covers `card` gives, never a note; then every label of
/// the published list that is not a mark of a game, as it is and in its
/// order; then the marks.
pub(super) fn compose(
    published: Option<&CuratorList>,
    favorites: &[GameKey],
    marks: &[GameKey],
    card: impl Fn(GameKey) -> (String, Option<ObjectRef>),
) -> CuratorList {
    let picks = favorites.iter().map(|game| {
        let (title, cover) = card(*game);
        Pick {
            game: game.0,
            note: None,
            title,
            cover,
        }
    });
    let kept = published.into_iter().flat_map(|list| &list.labels);
    let kept = kept.filter(|label| !marks_game(label)).cloned();
    let marks = marks.iter().map(|game| Label {
        target: game.0,
        rel: None,
        release: None,
        val: LABELS[0].to_owned(),
        built: None,
        at: Vec::new(),
    });
    CuratorList {
        picks: picks.collect(),
        labels: kept.chain(marks).collect(),
    }
}

/// A curator record sells nothing (protocol §6): price 0 and invoices off —
/// the rule the showcase reads a curator by.
pub(super) fn curator_record(read: &Read) -> Result<()> {
    check_curator(read).with_context(|| format!("запись №{}", read.game_id))
}

/// The published list of the record of `read`, from the role's `store`;
/// nothing before the first release. A published list that is not in the
/// store is an error: a press would replace labels it cannot see.
pub(super) fn published(game: GameKey, read: &Read, store: &Path) -> Result<Option<Published>> {
    let Some(current) = &read.record.current else {
        return Ok(None);
    };
    let missing = || {
        format!(
            "Опубликованный список записи №{} (релиз {}) не найден на этом компьютере. В нём могут быть другие метки списка, а публикация заменяет список целиком — поэтому лаунчер её не начинает. Подпишитесь на свою подборку на «Главной» по её адресу (кнопка копирования у «Адреса подборки»; у подписанной подборки — «Поделиться» в полосе кураторов), дождитесь, пока список загрузится, и нажмите «Опубликовать подборку» ещё раз.",
            read.game_id, current.release_id
        )
    };
    let root = current.manifest_root()?;
    let bytes =
        dodged_net::sealed_object_bytes(store, &root, MAX_MANIFEST_BYTES).with_context(missing)?;
    let manifest = Manifest::decode_verified(&root, &bytes)?;
    manifest.check_record(&game.0)?;
    let object = manifest
        .list()
        .context("текущий релиз записи — не список куратора")?
        .list;
    let bytes = dodged_net::sealed_object_bytes(store, &object.blake3, object.size)
        .with_context(missing)?;
    let list = manifest.decode_list(&bytes)?;
    Ok(Some(Published {
        name: manifest.page.title.clone(),
        list,
    }))
}

/// The id of the list draft: there is one collection per launcher, and its
/// draft is always this folder under the drafts root.
pub(super) const LIST_ID: &str = "0000000000000000";

/// The list draft kept under `root` ([`LIST_ID`]), with its id. A list draft
/// that a launcher before kept under another id is moved there once, at the
/// first read (a read that ran at once finds it moved); while it cannot be
/// moved it is read where it is.
pub(super) fn kept(root: &Path) -> Option<(String, Draft)> {
    let at_id = || {
        load(root, LIST_ID)
            .ok()
            .filter(|draft| draft.list.is_some())
            .map(|draft| (LIST_ID.to_owned(), draft))
    };
    if let Some(kept) = at_id() {
        return Some(kept);
    }
    let mut drafts = draft::all(root).into_iter();
    let (old, draft) = drafts.find(|(_, draft)| draft.list.is_some())?;
    match std::fs::rename(root.join(&old), root.join(LIST_ID)) {
        Ok(()) => Some((LIST_ID.to_owned(), draft)),
        Err(_) => at_id().or(Some((old, draft))),
    }
}

/// The list draft under `root`: the kept one as it is (changed only through
/// [`update`]), or a new one without a record and without a name. A vote
/// starts from it: it names no collection.
pub(super) fn own_kept(root: &Path) -> Result<(String, Draft)> {
    if let Some(kept) = kept(root) {
        return Ok(kept);
    }
    let draft = Draft {
        list: Some(ListDraft::default()),
        ..Draft::default()
    };
    save(root, LIST_ID, &draft)?;
    Ok((LIST_ID.to_owned(), draft))
}

/// The answer to a press that changes nothing.
pub(super) const SAME: &str = "Опубликованная подборка уже такая: имя, игры и метки не изменились.";

/// The list draft under `root` with the name `name` kept in it: the kept
/// draft, or a new one without a record.
pub(super) fn own(root: &Path, name: &str) -> Result<(String, Draft)> {
    let (id, _) = own_kept(root)?;
    let draft = update(root, &id, |draft| {
        draft.list.get_or_insert_with(ListDraft::default).name = name.to_owned();
        Ok(draft.clone())
    })?;
    Ok((id, draft))
}

/// «Подборка» as its page shows it: the kept name and record, what a press
/// would publish of `favorites` and `marks`, and how far that is from the
/// list in TON as the last read found it (`publishing`: the queue of the
/// collection runs). No TON; nothing written but the one move of an old
/// draft ([`kept`]).
pub(super) fn status(
    root: &Path,
    favorites: &BTreeSet<String>,
    launched: &BTreeSet<String>,
    marks: &BTreeSet<String>,
    network: i32,
    publishing: bool,
) -> Collection {
    let draft = kept(root).map(|(_, draft)| draft).unwrap_or_default();
    let shown = draft.list.as_ref().and_then(|list| list.shown.clone());
    let total_favorites = records(favorites).len();
    let picks = eligible_picks(favorites, launched).len();
    let local = Games::local(favorites, launched, marks);
    let published = shown.as_ref().map(|shown| &shown.games);
    let changes = local.changes(published.unwrap_or(&Games::default()));
    let publication = match (publishing, &shown) {
        (true, _) => Publication::Publishing,
        (false, Some(_)) if changes == 0 => Publication::Published,
        _ => Publication::Unpublished,
    };
    Collection {
        publication,
        changes,
        auto: shown.is_some_and(|shown| shown.own),
        name: draft.list.map(|list| list.name).unwrap_or_default(),
        picks,
        skipped_unlaunched: total_favorites.saturating_sub(picks),
        marks: records(marks).len(),
        link: draft.game_key.map(|game| ids::link(network, &game)),
        registering: draft.game_key.is_none() && draft.registering.is_some(),
        step: None,
        note: None,
        sign_link: None,
        place: None,
    }
}

/// Whether a favorite or a mark of this computer publishes itself
/// ([`Collection::auto`]), by the list draft under `root`. No TON.
pub(super) fn auto(root: &Path) -> bool {
    let shown = kept(root).and_then(|(_, draft)| draft.list?.shown);
    shown.is_some_and(|shown| shown.own)
}

/// Keeps in list draft `id` what a read of its record found: `shown`, none
/// before its first list.
pub(super) fn remember(root: &Path, id: &str, shown: Option<Shown>) -> Result<()> {
    update(root, id, |draft| {
        draft.list.get_or_insert_with(ListDraft::default).shown = shown;
        Ok(())
    })
}

/// Binds list draft `id` to its record: a curator record only, and once — a
/// built list names its record.
pub(super) fn bind(root: &Path, id: &str, game: GameKey, read: &Read) -> Result<Draft> {
    curator_record(read)?;
    update(root, id, |draft| {
        ensure!(draft.list.is_some(), "это не черновик подборки");
        if let Some(bound) = draft.game_key.filter(|bound| *bound != game) {
            anyhow::bail!(
                "подборка уже связана с записью {}…: к записи {}… её не привязать",
                short(&bound.to_hex()),
                short(&game.to_hex())
            );
        }
        draft.game_key = Some(game);
        draft.registering = None;
        Ok(draft.clone())
    })
}

/// Builds the list of `sealing` for the record of draft `id` and keeps it
/// in the draft: the draft names its root. Its version is the number the
/// release gets: one more than the record's current `releaseId`. A list that
/// changes nothing is not built.
pub(super) fn seal(root: &Path, id: &str, sealing: Sealing) -> Result<Draft> {
    let Sealing {
        name,
        next,
        old,
        read,
        store,
        cover_stores,
    } = sealing;
    let game = load(root, id)?.game_key;
    let game = game.context("у подборки ещё нет записи")?;
    curator_record(read)?;
    let (next, covers) = &covered(root, next, store, cover_stores);
    ensure!(
        !old.is_some_and(|old| old.name == name && old.list == *next),
        SAME
    );
    let current = read.record.current.as_ref();
    let version = current.map_or(0, |c| u64::from(c.release_id)) + 1;
    let page = ListPage {
        title: name,
        summary: "",
    };
    let (manifest, list) = author_list(&game.to_hex(), &version.to_string(), page, next, covers)
        .context("подборка не проходит проверку формата")?;
    let hash = hex::encode(blake3::hash(&manifest).as_bytes());
    let (manifest, list) = (String::from_utf8(manifest)?, String::from_utf8(list)?);
    update(root, id, |draft| {
        if draft.manifest.as_deref() != Some(&hash) {
            draft.staged = None;
        }
        draft.manifest = Some(hash);
        let kept = draft.list.take().unwrap_or_default();
        draft.list = Some(ListDraft {
            shown: kept.shown,
            name: name.to_owned(),
            sealed: Some(Sealed { manifest, list }),
        });
        Ok(draft.clone())
    })
}

/// `list` with the covers of its cards that the role's stores or local game
/// drafts hold, and their bytes, each once, in the order of the picks: a card
/// whose cover is held nowhere goes without one.
fn covered(
    root: &Path,
    list: &CuratorList,
    store: &Path,
    cover_stores: &[PathBuf],
) -> (CuratorList, Vec<Vec<u8>>) {
    let mut roots = cover_stores.to_vec();
    if !roots.iter().any(|dir| dir == store) {
        roots.push(store.to_path_buf());
    }
    let mut list = list.clone();
    let (mut covers, mut seen) = (Vec::new(), BTreeSet::new());
    for pick in &mut list.picks {
        let Some(cover) = pick.cover.filter(|cover| !seen.contains(&cover.blake3)) else {
            continue;
        };
        let bytes = dodged_net::sealed_object_bytes_in(&roots, &cover.blake3, cover.size)
            .or_else(|| draft::draft_image_bytes(root, &cover.blake3, cover.size));
        match bytes.filter(|bytes| bytes.len() as u64 == cover.size) {
            Some(bytes) => {
                seen.insert(cover.blake3);
                covers.push(bytes);
            }
            None => pick.cover = None,
        }
    }
    (list, covers)
}

/// One press on the record of draft `id`: the list of the favorites and the
/// marks of `press` over the published one, built and kept in the draft.
/// `card` gives the title and the cover of a game's page as the showcase
/// shows it (`Showcase::pick_card`), with fallback to the developer's own draft.
/// Without a title the card goes without one — the format allows an empty one,
/// and a client then shows «Игра №N» until the page arrives.
pub(super) fn press(
    root: &Path,
    id: &str,
    press: &Press,
    card: impl Fn(GameKey) -> (String, Option<ObjectRef>),
) -> Result<Draft> {
    let draft = load(root, id)?;
    let game = draft.game_key.context("у подборки ещё нет записи")?;
    let name = name(&draft.list.context("это не черновик подборки")?.name)?;
    let old = published(game, press.read, press.store)?;
    let next = compose(
        old.as_ref().map(|old| &old.list),
        &eligible_picks(press.favorites, press.launched),
        &records(press.marks),
        card,
    );
    let sealing = Sealing {
        name: &name,
        next: &next,
        old: old.as_ref(),
        read: press.read,
        store: press.store,
        cover_stores: press.cover_stores,
    };
    seal(root, id, sealing)
}

/// Puts the built list of `draft` into `store`: its covers, `list.json` and
/// the root. Covers are read from `cover_stores` (every library's pack & cache
/// stores, not the empty staging dir) or local game drafts under `root`. A
/// cover that has left all stores since the list was built refuses it: the
/// root would name an object nobody holds.
pub(super) fn stage(
    root: &Path,
    draft: &Draft,
    store: &Path,
    cover_stores: &[PathBuf],
) -> Result<Hash> {
    let sealed = draft.list.as_ref().and_then(|list| list.sealed.as_ref());
    let sealed = sealed.context("подборка ещё не собрана")?;
    let (manifest, list) = (sealed.manifest.as_bytes(), sealed.list.as_bytes());
    let named = Manifest::decode(manifest)?.list().map(|l| l.objects.clone());
    let mut roots = cover_stores.to_vec();
    if !roots.iter().any(|dir| dir == store) {
        roots.push(store.to_path_buf());
    }
    let covers = (named.unwrap_or_default().iter())
        .map(|o| {
            dodged_net::sealed_object_bytes_in(&roots, &o.blake3, o.size)
                .or_else(|| draft::draft_image_bytes(root, &o.blake3, o.size))
        })
        .collect::<Option<Vec<_>>>()
        .context("обложка игры подборки ушла из кэша: опубликуйте подборку заново")?;
    let store = dodged_net::PackStore::open(store)?;
    let (hash, _) = dodged_net::package::stage_list(&store, manifest, list, &covers)?;
    ensure!(
        draft.manifest.as_deref() == Some(hash.to_hex().as_str()),
        "подборка черновика изменилась: опубликуйте её заново"
    );
    Ok(*hash.as_bytes())
}
