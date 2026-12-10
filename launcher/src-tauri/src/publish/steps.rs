//! The steps of the wizard, each a plain function: what a command of
//! `commands` calls with its arguments. A step reads its draft from disk
//! again and saves it before it answers; the reads of TON it needs are made
//! here, and every message goes through `record::deliver` and its native
//! window. A game's draft goes `register` → `record` → `seed` → `release`;
//! a collection and a vote take the same steps by one button
//! (`own_curator`, `publish_list`).

use super::change::{plan, Change};
use super::draft::{self, bind, load, update, Draft, Registering};
use super::list::{self, Collection, Curator, Games, Pressed, Shown, Step};
use super::queue::{notify_updated as notify_collection_updated, on_updated as on_queue_updated, QUEUE};
use super::record::{
    deliver, deliver_direct, find_record, key_warnings, place_message, place_question,
    publish_message, register_message, terms, KeysForm, Sign, Signed,
};
use super::view::{Live, PreviousReleaseView};
use crate::catalog::Showcase;
use crate::core::{wallet_address, SendError};
use crate::delivery::Delivery;
use crate::releases::Read;
use crate::ton_reads::Freshness;
use anyhow::{anyhow, bail, ensure, Context, Result};
use dodged_package::Hash;
use dodged_sdk_proto::ids::{self, GameKey};
use dodged_ton::read::GameMutable;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tonlib_core::TonAddress;

static ON_PREFERENCES: OnceLock<Arc<dyn Fn() + Send + Sync>> = OnceLock::new();
static WAITING_AFTER_GAME: AtomicUsize = AtomicUsize::new(0);

/// Registers a callback invoked when the collection publishing queue starts,
/// advances, or finishes (`main` dispatches `dodged-collection`).
pub fn on_collection_updated(notify: impl Fn() + Send + Sync + 'static) {
    on_queue_updated(notify);
}

/// Registers a callback invoked when publishing adds a game to local
/// favorites (`main` dispatches `dodged-preferences`).
pub fn on_preferences_updated(notify: impl Fn() + Send + Sync + 'static) {
    let _ = ON_PREFERENCES.set(Arc::new(notify));
}

fn notify_preferences_updated() {
    if let Some(notify) = ON_PREFERENCES.get() {
        notify();
    }
}

struct WaitingAfterGame;

impl WaitingAfterGame {
    fn enter() -> Self {
        WAITING_AFTER_GAME.fetch_add(1, Ordering::AcqRel);
        notify_collection_updated();
        Self
    }
}

impl Drop for WaitingAfterGame {
    fn drop(&mut self) {
        WAITING_AFTER_GAME.fetch_sub(1, Ordering::AcqRel);
        notify_collection_updated();
    }
}

pub(super) fn is_launcher_draft(root: &Path, id: &str) -> bool {
    load(root, id).is_ok_and(|draft| draft::launcher(&draft))
}

/// The configured record of `game`, read with proofs, and the time of its
/// block.
pub(super) fn read(game: GameKey) -> Result<Read> {
    crate::ton_reads::configured(game, Freshness::Action)
}

/// [`read`] at a new head: a message sent a moment ago shows only there.
fn read_anew(game: GameKey) -> Result<Read> {
    crate::ton_reads::forget_head()?;
    read(game)
}

/// The record a developer names by the address of its game in this network:
/// a link `dodged://`, a GameKey or the TON address of the record.
pub(super) fn named(key: &str) -> Result<GameKey> {
    crate::catalog::game_address(key, crate::ton_reads::family().network_id)
}

/// What the view of a draft shows beside the draft: the wallet, the state of
/// sharing and, for a bound draft, its record — with the price in force at
/// the block read (a pending price whose time came is the price a buyer
/// pays, though the record moves it into `price` only at its next message).
pub(super) fn context(sharing: &Delivery, game: Option<GameKey>) -> Result<Live> {
    let record = game.map(read).transpose()?;
    if let (Some(game), Some(read)) = (game, &record) {
        let _ = sharing.note_release(game, read.clone());
    }
    Ok(Live {
        wallet: wallet_address(),
        sharing: sharing.sharing_requested(),
        closed: sharing.closed_from_outside(),
        record: record.map(|read| {
            let mut record = read.record;
            record.price = record.effective_price(read.at).clone();
            record.price_usd = record.effective_price_usd(read.at).clone();
            (read.game_id, record)
        }),
        previous: None,
    })
}

/// Attaches locally available previous release metadata for `draft` onto `cx`.
pub(super) fn with_previous(
    mut cx: Live,
    root: &Path,
    id: &str,
    draft: &Draft,
    sharing: &Delivery,
) -> Live {
    let current = cx
        .record
        .as_ref()
        .and_then(|(_, r)| r.current.as_ref())
        .map(|c| {
            let mut bytes = [0u8; 32];
            let raw = c.manifest_hash.to_bytes_be();
            let offset = 32usize.saturating_sub(raw.len());
            bytes[offset..].copy_from_slice(&raw[raw.len().saturating_sub(32)..]);
            (c.release_id, bytes)
        });
    let stores = sharing.pack_stores();
    if let Some(prev) = draft::previous_release(
        root,
        id,
        draft,
        current.map(|(_, hash)| hash),
        &stores,
    ) {
        cx.previous = Some(PreviousReleaseView {
            release_id: current.map(|(n, _)| n),
            page: prev.page,
            images: prev.images,
            can_copy_images: prev.has_images,
        });
    }
    cx
}

/// The number the record of `draft` gives its next release (protocol §3.4)
/// and the `manifestHash` of its current release, read at a new head; 1 and
/// none before the record exists.
pub(super) fn next_release(draft: &Draft) -> Result<(u32, Option<dodged_package::Hash>)> {
    let Some(game) = draft.game_key else {
        return Ok((1, None));
    };
    let read = read_anew(game)?;
    let current = read.current().map(|(manifest, _)| manifest);
    let next = read.record.current.map_or(0, |current| current.release_id) + 1;
    Ok((next, current))
}

/// `Register` of a new record for draft `id`.
pub(super) fn register(root: &Path, id: &str, keys: &KeysForm, sign: Sign) -> Result<Signed> {
    let _one = draft::busy(id)?;
    let draft = load(root, id)?;
    ensure!(
        draft.packed.is_some() || draft.list.is_some(),
        "сначала упакуйте игру"
    );
    ensure!(
        draft.game_key.is_none(),
        "игра уже связана с записью {}",
        draft.game_key.map(|g| g.to_hex()).unwrap_or_default()
    );
    if let Some(earlier) = &draft.registering {
        // A second `Register` is a second record and a second deposit.
        crate::ton_reads::forget_head()?;
        if registered(root, id, earlier)?.is_some() {
            record(root, id, None)?;
            bail!("Запись уже создана прежним нажатием: мастер привязал к ней игру, второй раз платить не нужно.");
        }
        if let Some(left) = register_wait(earlier.sent_at, crate::freshness::unix_now()) {
            bail!(
                "Прежняя запись ещё ищется в TON. Если она не появится, создать новую можно через {} мин.",
                left.div_ceil(60)
            );
        }
    }
    let wallet = wallet_address();
    const CURATOR: &str =
        "запись куратора регистрируется с ценой 0 и без ключа квитанций";
    let list = draft.list.is_some();
    // The rate is read only for a price above 0, which a curator record
    // never has.
    let terms = terms(keys, wallet.as_ref(), || {
        ensure!(!list, CURATOR);
        Ok(crate::ton_reads::usd_rate(Freshness::Action)?.value.last_rate)
    })?;
    if list {
        crate::catalog::curator_terms(&terms.price, &terms.invoice_key).context(CURATOR)?;
    }
    let family = crate::ton_reads::family();
    let count = crate::ton_reads::game_count()?;
    let slots = (count..count.saturating_add(8)).map(|id| family.game_sale(id));
    let own = record_own(slots.collect::<Result<_, _>>()?, &terms.keys)?;
    ensure!(
        crate::core::payout_ok(
            &terms.keys.seller_payout,
            wallet.as_ref(),
            &own,
            crate::ton_reads::payout_allowed
        )?,
        crate::core::NOT_A_WALLET
    );
    let warnings = key_warnings(&terms.keys, wallet.as_ref());
    let prices = crate::ton_reads::prices()?;
    let due = crate::ton_reads::rent_due(&family.store_root, &prices)?;
    let message = register_message(&terms, &prices, &due)?;
    let earlier = draft.registering;
    let registering = Registering {
        from: count,
        publisher: terms.keys.publisher.to_hex(),
        guardian: terms.keys.guardian.to_hex(),
        payout: terms.keys.seller_payout.to_hex(),
        price: terms.price.to_string(),
        price_usd: terms.price_usd.to_string(),
        invoice_key: terms.invoice_key.to_string(),
        sent_at: None,
    };
    update(root, id, |draft| {
        draft.registering = Some(registering);
        Ok(())
    })?;
    let delivered = deliver_direct(&message, sign);
    update(root, id, |draft| {
        keep_register(draft, earlier, &delivered, crate::freshness::unix_now());
        Ok(())
    })?;
    let mut signed = delivered?;
    signed.warnings = warnings;
    Ok(signed)
}

/// What `draft` keeps of its `Register` once [`deliver`] answered
/// `delivered` at `now`: a message that may have gone holds the next one
/// for [`REGISTER_WAIT`] (`sent_at`); one that surely did not — the refusal
/// in the window among them — gives back the `earlier` registering, so the
/// next press registers at once.
pub(super) fn keep_register(
    draft: &mut Draft,
    earlier: Option<Registering>,
    delivered: &Result<Signed>,
    now: u64,
) {
    if delivered.as_ref().is_err_and(|error| !maybe_sent(error)) {
        draft.registering = earlier;
    } else if let Some(registering) = &mut draft.registering {
        registering.sent_at = Some(now);
    }
}

/// Whether `error` of [`deliver`] leaves the message maybe sent: a send
/// with an unknown result, which may still land. Any other error — the
/// refusal in the window among them — sent nothing.
pub(super) fn maybe_sent(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<SendError>()
        .is_some_and(SendError::maybe_sent)
}

/// How long a new record of a draft waits for the one `Register` sent
/// before it, at most: a sent record shows in TON within a minute or so.
pub(super) const REGISTER_WAIT: u64 = 5 * 60;

/// Seconds left before draft's next `Register` may go: some while the one
/// sent at `sent_at` may still show, none when nothing was sent.
pub(super) fn register_wait(sent_at: Option<u64>, now: u64) -> Option<u64> {
    let left = (sent_at? + REGISTER_WAIT).saturating_sub(now);
    (left > 0).then_some(left)
}

/// What the payout address of a record with `keys` may not name and a read
/// cannot tell before deployment (`core::payout_ok`): `records` — the
/// record itself, or the `GameSale` slots a new one may take — and the
/// `VipPass` contracts of its keys (§3.5).
pub(super) fn record_own(
    mut records: Vec<TonAddress>,
    keys: &dodged_ton::body::Keys,
) -> Result<Vec<TonAddress>> {
    let family = crate::ton_reads::family();
    for key in [&keys.publisher, &keys.guardian, &keys.seller_payout] {
        records.push(family.vip_pass(key)?);
    }
    Ok(records)
}

/// The record the `Register` of draft `id` made, if it shows in TON now:
/// the first one from the count before it with its terms that no other
/// draft took.
fn registered(root: &Path, id: &str, registering: &Registering) -> Result<Option<GameKey>> {
    let count = crate::ton_reads::game_count()?;
    let others = draft::all(root).into_iter().filter(|(other, _)| other != id);
    let taken: Vec<GameKey> = others.filter_map(|(_, other)| other.game_key).collect();
    let usd_rate = &crate::ton_reads::family().usd_rate.address;
    let found = find_record(registering, usd_rate, count, &taken, |game_id| {
        let game = crate::ton_reads::game_key_by_id(game_id)?;
        Ok(read(game).ok().map(|read| (game, read.record)))
    })?;
    Ok(found.map(|(_, game)| game))
}

/// Binds draft `id` to its record: an existing one (`key`: the address of
/// its game) or the one its `Register` made. Then reads the record.
pub(super) fn record(root: &Path, id: &str, key: Option<&str>) -> Result<Draft> {
    let draft = load(root, id)?;
    // A message sent a moment ago shows only in a new head.
    crate::ton_reads::forget_head()?;
    let game = match key.map(str::trim) {
        Some(key) => {
            let game = named(key)?;
            read(game)?;
            game
        }
        None => match (draft.game_key, &draft.registering) {
            (Some(game), _) => game,
            (None, Some(registering)) => {
                let Some(game) = registered(root, id, registering)? else {
                    bail!("Новая запись ещё не появилась в TON: обычно на это уходит до минуты.");
                };
                game
            }
            (None, None) => bail!("сначала зарегистрируйте запись или укажите существующую"),
        },
    };
    if draft.list.is_some() {
        return list::bind(root, id, game, &read(game)?);
    }
    if draft.game_key == Some(game) && draft.manifest.is_some() {
        return Ok(draft);
    }
    bind(root, id, game)
}

/// Puts the release of draft `id` into the role's store: the role serves it
/// while «Раздавать» is on.
pub(super) fn seed(root: &Path, id: &str, sharing: &Delivery) -> Result<Draft> {
    let loaded = load(root, id)?;
    // Curator lists and launcher builds are small metadata/binaries that always
    // seed from the default store 0; only game drafts use an added library.
    let target = if loaded.list.is_some() || draft::launcher(&loaded) {
        None
    } else {
        loaded.packs_library.or_else(|| sharing.publish_library())
    };
    let cover_stores = sharing.pack_stores();
    let laid_out = |store: &Path, library: Option<&Path>| {
        draft::stage_with_covers(root, id, store, library, &cover_stores).map_err(crate::work::text)
    };
    let given_back = |staging: &Path| draft::give_back(root, id, staging);
    let staged = sharing
        .seed_release_in(target.as_deref(), laid_out, given_back)
        .map_err(|e| anyhow!(e))?;
    update(root, id, |draft| {
        draft.staged = Some(hex::encode(staged));
        Ok(draft.clone())
    })
}

/// `Publish` of the manifest of draft `id`, written to the publish journal
/// of `sharing` before it is signed. A game's release is put into the role's
/// store first: the record names no release that nobody has.
pub(super) fn publish(root: &Path, id: &str, sign: Sign, sharing: &Delivery) -> Result<Signed> {
    let draft = load(root, id)?;
    if draft.list.is_none() && (draft.staged.is_none() || draft.staged != draft.manifest) {
        seed(root, id, sharing)?;
    }
    release(root, id, sign, |game, manifest| {
        let journalled = sharing.journal_publish(game, manifest);
        journalled.map_err(|e| anyhow!(e))
    })
    .inspect(|signed| {
        // Only a release sent from here: a link signs nothing yet.
        crate::sources::adopt_published(
            draft.game_key.filter(|_| signed.sent.is_some()),
            draft.manifest.as_deref(),
            draft.source.as_deref().filter(|_| !draft::launcher(&draft)),
        )
    })
}

/// The publish step with the journal passed in.
pub(super) fn release(
    root: &Path,
    id: &str,
    sign: Sign,
    journal: impl FnOnce(GameKey, Hash) -> Result<()>,
) -> Result<Signed> {
    let draft = load(root, id)?;
    let game = draft.game_key.context("сначала свяжите игру с записью")?;
    let read = read(game)?;
    let wallet = wallet_address();
    release_draft(
        &draft,
        read.game_id,
        &read.record,
        wallet.as_ref(),
        sign,
        journal,
    )
}

/// `Publish` of the manifest of `draft` to its record, read a moment ago:
/// the launcher's wallet signs only as the publisher of that record.
pub(super) fn release_draft(
    draft: &Draft,
    game_id: u64,
    record: &GameMutable,
    wallet: Option<&TonAddress>,
    sign: Sign,
    journal: impl FnOnce(GameKey, Hash) -> Result<()>,
) -> Result<Signed> {
    let game = draft.game_key.context("сначала свяжите игру с записью")?;
    let manifest_hex = draft
        .manifest
        .as_deref()
        .context("сначала свяжите игру с записью")?;
    let manifest: Hash = hex::decode(manifest_hex)?
        .try_into()
        .map_err(|_| anyhow!("manifestHash черновика повреждён"))?;
    // A list takes effect at once: it is published only after it is seeded.
    ensure!(
        draft.list.is_none() || draft.staged.as_deref() == Some(manifest_hex),
        "сначала соберите список и начните его раздавать: иначе запись назовёт список, которого ни у кого нет"
    );
    if sign == Sign::Wallet {
        ensure!(
            wallet == Some(&record.keys.publisher),
            "Издатель записи — не кошелёк этого лаунчера: подпишите `Publish` ссылкой на устройстве издателя."
        );
    }
    let message = publish_message(game, &manifest)?;
    // Write-ahead: a `Publish` missing from the journal would raise «Это не
    // вы?» on the publisher's own release (policy §2).
    journal(game, manifest)?;
    let _ = game_id;
    deliver_direct(&message, sign)
}

/// Adds the developer's own published game to this computer's favorites (and
/// marks it eligible for their curator collection without requiring a separate
/// P2P download/launch) when it is not already there.
/// Returns `true` if newly added to favorites, `false` if already present.
pub(super) fn remember_own_game(app_data: &Path, game: GameKey) -> Result<bool> {
    let service = dodged_core::PreferencesService::new(app_data)?;
    let hex = game.to_hex();
    let _ = service.record_launched(&hex)?;
    if service.status()?.favorites.contains(&hex) {
        return Ok(false);
    }
    service.set_favorite(&hex, true)?;
    Ok(true)
}

/// After a game release is sent from this launcher, includes that game in the
/// developer's favorites/curator collection (skipping curator lists and
/// launcher builds). Returns `Some((game, manifest_hex))` when newly added.
pub(super) fn include_published_game(root: &Path, id: &str) -> Result<Option<(GameKey, String)>> {
    let draft = load(root, id)?;
    if draft.list.is_some() || draft::launcher(&draft) {
        return Ok(None);
    }
    let (Some(game), Some(manifest)) = (draft.game_key, draft.manifest) else {
        return Ok(None);
    };
    let app_data = dodged_core::Paths::discover()?.app_data;
    match remember_own_game(&app_data, game)? {
        true => {
            notify_preferences_updated();
            Ok(Some((game, manifest)))
        }
        false => Ok(None),
    }
}

/// Waits in the background for the just-sent game `Publish` (`manifest_hex`)
/// to land in TON — ensuring the wallet's `seqno` has advanced and will not
/// collide with `wallet-pending` — then triggers auto-publication of the
/// developer's curator collection (`marks_changed`). No-op when the collection
/// is not yet live/auto-published.
pub(super) fn publish_collection_after_game(
    sharing: Delivery,
    showcase: Showcase,
    game: GameKey,
    manifest_hex: String,
) {
    if !draft::drafts_root().is_ok_and(|root| list::auto(&root)) {
        return;
    }
    let Ok(bytes) = hex::decode(&manifest_hex) else {
        return;
    };
    let Ok(expected): Result<Hash, _> = bytes.try_into() else {
        return;
    };
    let waiting = WaitingAfterGame::enter();
    std::thread::spawn(move || {
        let _waiting = waiting;
        let until = std::time::Instant::now() + SHOW_WAIT;
        while std::time::Instant::now() < until {
            std::thread::sleep(SHOW_STEP);
            let landed = read_anew(game)
                .ok()
                .and_then(|r| r.current())
                .is_some_and(|(hash, _)| hash == expected);
            if landed {
                marks_changed(&sharing, &showcase);
                return;
            }
        }
    });
}

/// The title and cover of `game` for a published curator list: from the
/// showcase once a verified manifest is loaded (preserving hidden text and
/// omitted covers verbatim), falling back to the developer's own local draft
/// only while the showcase has no verified page of `game` yet.
fn pick_card(
    root: &Path,
    showcase: &Showcase,
    game: GameKey,
) -> (String, Option<dodged_package::ObjectRef>) {
    showcase
        .pick_card(game)
        .unwrap_or_else(|| draft::own_pick_card(root, game))
}

/// The favorites and the marks «flagged» of this launcher, the old ones
/// taken off first (`Showcase::tidy`, policy §6).
fn preferences(showcase: &Showcase) -> Result<dodged_core::Preferences> {
    let root = dodged_core::Paths::discover()?.app_data;
    showcase.tidy(&dodged_core::PreferencesService::new(&root)?)
}

/// Games launched on (or published from) this computer: durable
/// `preferences.launched` merged with any prior entries in `state/played.json`.
fn launched_games(chosen: &dodged_core::Preferences) -> std::collections::BTreeSet<String> {
    let mut launched = chosen.launched.clone();
    if let Ok(state) = dodged_core::Paths::state_dir() {
        launched.extend(dodged_core::played::known_games(&state));
    }
    launched
}

/// «Подборка» as its page shows it: the name, what a press would publish
/// and how far it is from the list in TON, the address of the curator
/// record and its place on the Board as `showcase` read it last; `pressed`
/// — what a press did, else why the queue ended last. No TON.
pub(super) fn collection_status(
    pressed: Option<Pressed>,
    showcase: &Showcase,
) -> Result<Collection> {
    let chosen = preferences(showcase)?;
    let launched = launched_games(&chosen);
    let family = crate::ton_reads::family();
    let root = draft::drafts_root()?;
    let (favorites, marks) = (&chosen.favorites, &chosen.unacceptable);
    let (step, note, sign_link) = pressed.map_or((None, QUEUE.note(), None), |p| {
        (Some(p.step), p.note, p.sign_link)
    });
    let record = list::kept(&root).and_then(|(_, draft)| draft.game_key);
    let now = u32::try_from(crate::freshness::unix_now()).unwrap_or(u32::MAX);
    let publishing = QUEUE.running() || WAITING_AFTER_GAME.load(Ordering::Acquire) > 0;
    Ok(Collection {
        step,
        note,
        sign_link,
        place: record.and_then(|game| showcase.board_offer(Some(game), now)),
        ..list::status(&root, favorites, &launched, marks, family.network_id, publishing)
    })
}

/// «Занять место» / «Продлить»: `Propose` of the record of the published
/// collection to the Board, after its native window, at the price of the
/// place it takes (policy §6). The price goes to the Treasury; a record
/// whose place is live takes no other.
pub(super) fn board_place(showcase: &Showcase) -> Result<Collection> {
    let kept = list::kept(&draft::drafts_root()?);
    let game = kept
        .and_then(|(_, draft)| draft.game_key)
        .context("Сначала опубликуйте подборку: на доску встаёт её запись.")?;
    place(game)?;
    showcase.refresh_board_later();
    collection_status(Some(Pressed::of(Step::Placed)), showcase)
}

/// The place of curator record `game` on the Board: `Quote{Propose}` to the
/// UsdRate with the ceiling of the place (`place_message`), after its native
/// window.
pub(super) fn place(game: GameKey) -> Result<Signed> {
    let (read, price) = placeable(game)?;
    // A second `Quote` while the first waits on the UsdRate would be
    // refused by the Board (438) and lose its gas and `rateFees()`.
    if let Some(wallet) = wallet_address() {
        let rate = crate::ton_reads::usd_rate(Freshness::Action)?.value;
        let board = &crate::ton_reads::family().board.address;
        ensure!(
            !crate::core::quote_waiting(&rate, &wallet, board),
            "Оплата места уже отправлена, ждём подтверждения."
        );
    }
    let prices = crate::ton_reads::prices()?;
    let family = crate::ton_reads::family();
    let due = crate::ton_reads::rent_due(&family.board.address, &prices)?;
    let rate_due = crate::ton_reads::rent_due(&family.usd_rate.address, &prices)?;
    let node_key = crate::core::nodes_key().context("Войдите в аккаунт, чтобы занять место.")?;
    let message = place_message(game, &node_key, &prices, &price, &due, &rate_due)?;
    let signed = deliver(
        &message,
        Sign::Wallet,
        &place_question(read.game_id, &price),
    )?;
    // The keeper writes the nodes of a place it sees in the last read of the
    // Board: the next pass reads it anew.
    crate::ton_reads::forget_board();
    Ok(signed)
}

/// Whether curator record `game` may take a place on the Board now, and the
/// price of the place: the one rule of [`place`].
pub(super) fn placeable(game: GameKey) -> Result<(Read, crate::ton_reads::PlacePrice)> {
    let read = read_anew(game)?;
    on_board(game, &read, &dodged_net::managed_pack_root()?)?;
    let day = |at: u32| crate::freshness::date(u64::from(at));
    let price = match crate::ton_reads::board_price(game)? {
        Ok(price) => price,
        Err(crate::ton_reads::BoardBusy::Placed(until)) => {
            anyhow::bail!("Ваша подборка уже стоит на доске до {}.", day(until))
        }
        Err(crate::ton_reads::BoardBusy::Full(first)) => anyhow::bail!(
            "Свободных мест на доске нет{}.",
            first.map_or(String::new(), |at| format!(": ближайшее освободится {}", day(at)))
        ),
    };
    Ok((read, price))
}

/// Whether the record of `read` is shown on the Board: a curator record,
/// not frozen, whose current release is a collection (a launcher's or a
/// game's record is shown to nobody there: its place is money lost). The
/// release is read from the role's `store`.
pub(super) fn on_board(game: GameKey, read: &Read, store: &Path) -> Result<()> {
    crate::catalog::check_curator(read)?;
    ensure!(
        !read.record.frozen,
        "Запись подборки заморожена: замороженная запись не может занять место на доске."
    );
    ensure!(
        list::published(game, read, store)?.is_some(),
        "Сначала опубликуйте подборку: запись без списка на доске не видна."
    );
    Ok(())
}

/// «Опубликовать подборку» under `name`: the next step of the one button.
/// Without a record — `Register` of a curator record (price 0, every key the
/// launcher's wallet); while that record has not shown — nothing; with the
/// record — the list of the favorites and the marks as they stand now, put
/// into the role's store and published. Each message after its native window.
/// Signed here, the `Publish` is a round of the queue ([`QUEUE`]): it is
/// waited for in TON in the background, and while it is, a press only asks
/// for one more round. Signed on another device, the answer is its link.
pub(super) fn collection(
    name: &str,
    sharing: &Delivery,
    showcase: &Showcase,
) -> Result<Collection> {
    let root = draft::drafts_root()?;
    let (id, draft) = list::own(&root, &list::name(name)?)?;
    let read = match own_curator(&root, &id, draft)? {
        Curator::Ready(read) => read,
        Curator::Not(pressed) => return collection_status(Some(pressed), showcase),
    };
    let wallet = wallet_address();
    if wallet.as_ref() == Some(&read.record.keys.publisher) {
        if !QUEUE.begin() {
            return collection_status(None, showcase);
        }
        let first = round(sharing, showcase, Some(read), true);
        if !go_on(first, sharing, showcase)? {
            bail!(list::SAME);
        }
        return collection_status(Some(Pressed::of(Step::Published)), showcase);
    }
    let chosen = preferences(showcase)?;
    let launched = launched_games(&chosen);
    let store = dodged_net::managed_pack_root()?;
    let cover_stores = sharing.pack_stores();
    let game = read_game(&root, &id)?;
    note_shown(&root, &id, game, &read, wallet.as_ref(), &store)?;
    let press = list::Press {
        read: &read,
        store: &store,
        cover_stores: &cover_stores,
        favorites: &chosen.favorites,
        launched: &launched,
        marks: &chosen.unacceptable,
    };
    list::press(&root, &id, &press, |game| pick_card(&root, showcase, game))?;
    let sign_link = publish_list(&root, &id, sharing, &read)?;
    let pressed = Pressed {
        sign_link,
        ..Pressed::of(Step::Published)
    };
    collection_status(Some(pressed), showcase)
}

/// How long a sent `Publish` of a collection is waited for in TON, and how
/// often the record is read meanwhile.
const SHOW_WAIT: Duration = Duration::from_secs(180);
const SHOW_STEP: Duration = Duration::from_secs(5);

/// The record of list draft `id`.
fn read_game(root: &Path, id: &str) -> Result<GameKey> {
    load(root, id)?.game_key.context("у подборки ещё нет записи")
}

fn shown(published: &list::Published, own: bool) -> Shown {
    Shown {
        games: Games::of(&published.list),
        own,
    }
}

/// Keeps in list draft `id` the list the record of `game` shows by `read`
/// (from the role's `store`) and whether `wallet` is its publisher — what
/// [`list::auto`] goes by. Answers both.
pub(super) fn note_shown(
    root: &Path,
    id: &str,
    game: GameKey,
    read: &Read,
    wallet: Option<&TonAddress>,
    store: &Path,
) -> Result<(bool, Option<list::Published>)> {
    let own = wallet == Some(&read.record.keys.publisher);
    let old = list::published(game, read, store)?;
    list::remember(root, id, old.as_ref().map(|old| shown(old, own)))?;
    Ok((own, old))
}

/// A `Publish` of list draft `id` a round sent: the release of `game` TON
/// is to show.
pub(super) struct Sent {
    root: PathBuf,
    id: String,
    game: GameKey,
    release: u32,
    first_publish: bool,
}

impl Sent {
    /// The `Publish` of list draft `id` just sent by the launcher's wallet
    /// over the record as `read` found it.
    pub(super) fn of(root: &Path, id: &str, read: &Read, first_publish: bool) -> Result<Self> {
        Ok(Self {
            root: root.to_owned(),
            id: id.to_owned(),
            game: read_game(root, id)?,
            release: read.record.current.as_ref().map_or(0, |c| c.release_id) + 1,
            first_publish,
        })
    }
}

/// Goes on with the queue a press took ([`QUEUE`]) from its first round: a
/// refusal or an error ends it at once and is the answer; otherwise it waits
/// for TON, and for the presses that came meanwhile, in the background.
/// `true` — the first round sent a `Publish`.
pub(super) fn go_on(
    first: Result<Option<Sent>>,
    sharing: &Delivery,
    showcase: &Showcase,
) -> Result<bool> {
    if let Err(error) = &first {
        QUEUE.fail(error);
    }
    let first = first?;
    let sent = first.is_some();
    let (sharing, showcase) = (sharing.clone(), showcase.clone());
    std::thread::spawn(move || {
        let next = || round(&sharing, &showcase, None, false);
        let settle_one = |sent| settle(sent, &showcase);
        QUEUE.drive(Ok(first), next, settle_one)
    });
    Ok(sent)
}

/// A favorite or a mark changed on this computer (policy §6): a collection
/// in TON whose publisher is the launcher's wallet publishes it by itself,
/// a round of [`QUEUE`] after its native window, and so does a press while
/// a round runs. Any other collection — not published yet, or signed on
/// another device — waits for the button.
pub fn marks_changed(sharing: &Delivery, showcase: &Showcase) {
    let auto = draft::drafts_root().is_ok_and(|root| list::auto(&root));
    if !QUEUE.press(auto) {
        return;
    }
    let (sharing, showcase) = (sharing.clone(), showcase.clone());
    std::thread::spawn(move || {
        let next = || round(&sharing, &showcase, None, false);
        let settle_one = |sent| settle(sent, &showcase);
        QUEUE.drive(next(), next, settle_one);
    });
}

/// One round of the queue: the record read anew (or `read`, a moment ago),
/// its published list kept in the draft; then, signed here and different
/// from it, the favorites and the marks as they stand now built, put into
/// the role's store and published after the native window. `None` — the
/// list in TON is the same, or another device signs it.
/// `explicit` is true for a manual button press, allowing card title/cover
/// refreshes even when the set of GameKeys is unchanged.
fn round(
    sharing: &Delivery,
    showcase: &Showcase,
    read: Option<Read>,
    explicit: bool,
) -> Result<Option<Sent>> {
    let root = draft::drafts_root()?;
    let (id, draft) = list::kept(&root).context("подборки на этом компьютере нет")?;
    let game = draft.game_key.context("у подборки ещё нет записи")?;
    let wallet = wallet_address().context("войдите в аккаунт, чтобы опубликовать подборку")?;
    let read = match read {
        Some(read) => read,
        None => read_anew(game)?,
    };
    let store = dodged_net::managed_pack_root()?;
    let (own, old) = note_shown(&root, &id, game, &read, Some(&wallet), &store)?;
    if !own {
        return Ok(None);
    }
    let first_publish = old.is_none();
    let chosen = preferences(showcase)?;
    let launched = launched_games(&chosen);
    let local = Games::local(&chosen.favorites, &launched, &chosen.unacceptable);
    let name = draft.list.map(|list| list.name).unwrap_or_default();
    if !explicit && old.is_some_and(|old| old.name == name && Games::of(&old.list) == local) {
        return Ok(None);
    }
    let cover_stores = sharing.pack_stores();
    let press = list::Press {
        read: &read,
        store: &store,
        cover_stores: &cover_stores,
        favorites: &chosen.favorites,
        launched: &launched,
        marks: &chosen.unacceptable,
    };
    match list::press(&root, &id, &press, |game| pick_card(&root, showcase, game)) {
        Ok(_) => {}
        Err(error) if error.to_string() == list::SAME => return Ok(None),
        Err(error) => return Err(error),
    }
    publish_list(&root, &id, sharing, &read)?;
    Sent::of(&root, &id, &read, first_publish).map(Some)
}

/// Waits until TON shows the release `sent` made, at most [`SHOW_WAIT`];
/// then keeps the list the record shows, read from the store — not the one
/// sent: a vote may have published another meanwhile. On the first release of
/// a collection, automatically subscribes this launcher so Home shows it.
fn settle(sent: Sent, showcase: &Showcase) -> Result<()> {
    let until = std::time::Instant::now() + SHOW_WAIT;
    loop {
        std::thread::sleep(SHOW_STEP);
        let seen = |read: &Read| {
            let current = read.record.current.as_ref();
            current.is_some_and(|current| current.release_id >= sent.release)
        };
        if let Some(read) = read_anew(sent.game).ok().filter(seen) {
            let store = dodged_net::managed_pack_root()?;
            let (root, id, wallet) = (&sent.root, &sent.id, wallet_address());
            note_shown(root, id, sent.game, &read, wallet.as_ref(), &store)?;
            if sent.first_publish {
                showcase.subscribe_own(sent.game);
            } else {
                showcase.refresh_if_subscribed(sent.game);
            }
            return Ok(());
        }
        ensure!(
            std::time::Instant::now() < until,
            "Публикация подборки ещё не видна в TON: изменения ждут на этом компьютере следующего нажатия."
        );
    }
}

/// The curator record of list draft `id` (`draft`), read a moment ago — or
/// the step that leads to it: without a record `Register` is sent (price 0,
/// every key the launcher's wallet; its native window), and while that
/// record has not shown the answer is `Waiting` with the reason. A record
/// that has not shown in [`REGISTER_WAIT`] is registered again (`register`
/// looks for it once more first). The one two-step path of a collection and
/// of a first vote on a launcher version.
pub(super) fn own_curator(root: &Path, id: &str, mut draft: Draft) -> Result<Curator<Read>> {
    if draft.game_key.is_none() {
        let now = crate::freshness::unix_now();
        match draft.registering.as_ref().map(|_| record(root, id, None)) {
            Some(Ok(bound)) => draft = bound,
            Some(Err(error)) if !register_again(draft.registering.as_ref(), now) => {
                return Ok(Curator::Not(Pressed {
                    note: Some(crate::work::text(error)),
                    ..Pressed::of(Step::Waiting)
                }))
            }
            _ => return register_curator(root, id),
        }
    }
    let game = draft.game_key.context("у подборки ещё нет записи")?;
    Ok(Curator::Ready(read_anew(game)?))
}

/// Whether a press on a list draft whose record has not shown sends
/// `Register` (again) at `now`: nothing was registered, or the one sent
/// (`registering`) has not shown in [`REGISTER_WAIT`]; else it waits.
pub(super) fn register_again(registering: Option<&Registering>, now: u64) -> bool {
    registering.is_none_or(|registering| register_wait(registering.sent_at, now).is_none())
}

/// `Register` of the curator record of list draft `id`: price 0, every key
/// the launcher's wallet.
fn register_curator(root: &Path, id: &str) -> Result<Curator<Read>> {
    register(root, id, &KeysForm::default(), Sign::Wallet)?;
    Ok(Curator::Not(Pressed::of(Step::Registered)))
}

/// Puts the built list of draft `id` into the role's store and publishes
/// it: by the launcher's wallet after the native window when it is the
/// publisher of the curator record (`read`), else the answer is the link
/// `ton://transfer` to sign on the publisher's device (policy §9).
pub(super) fn publish_list(
    root: &Path,
    id: &str,
    sharing: &Delivery,
    read: &Read,
) -> Result<Option<String>> {
    seed(root, id, sharing)?;
    let sign = match wallet_address().as_ref() == Some(&read.record.keys.publisher) {
        true => Sign::Wallet,
        false => Sign::Link,
    };
    Ok(publish(root, id, sign, sharing)?.link)
}

/// The record `key` names, read at a new head: a message sent a moment ago
/// shows only there.
pub(super) fn managed(key: &str) -> Result<(GameKey, Read)> {
    let game = named(key.trim())?;
    let read = read_anew(game)
        .with_context(|| format!("запись {} не прочитана в TON", game.to_hex()))?;
    Ok((game, read))
}

/// One change of the record `key` names, signed by `sign`.
pub(super) fn change(key: &str, change: &Change, sign: Sign) -> Result<Signed> {
    let (game, read) = managed(key)?;
    // A next payout address that runs a code of the family (this or
    // another record, a receipt, a profile) would lock the money: the rule
    // says so before anything is signed.
    if let Some(payout) = change.payout() {
        let own = record_own(vec![crate::releases::sale(game)], &read.record.keys)?;
        ensure!(
            crate::core::payout_ok(
                &payout?,
                wallet_address().as_ref(),
                &own,
                crate::ton_reads::payout_allowed
            )?,
            crate::core::NOT_A_WALLET
        );
    }
    change_record(game, &read, wallet_address().as_ref(), change, sign)
}

/// The change with the read and the launcher's wallet passed in: that wallet
/// signs only as the key of the record the message is of.
pub(super) fn change_record(
    game: GameKey,
    read: &Read,
    wallet: Option<&TonAddress>,
    change: &Change,
    sign: Sign,
) -> Result<Signed> {
    let rate = || Ok(crate::ton_reads::usd_rate(Freshness::Action)?.value.last_rate);
    let planned = plan(game, read, change, rate)?;
    if sign == Sign::Wallet {
        planned.signed_by(wallet)?;
    }
    // Changing the payout address transfers future revenue irreversibly:
    // keep the native confirmation window for it; other service changes sign
    // directly (docs/decisions.md, 28.11).
    let mut signed = if matches!(change, Change::Payout { .. }) {
        deliver(&planned.message, sign, &planned.facts.join("\n"))?
    } else {
        deliver_direct(&planned.message, sign)?
    };
    signed.facts = planned.facts;
    Ok(signed)
}

/// What a record this launcher knows as its own is.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnKind {
    Game,
    CuratorList,
    Launcher,
}

/// One line of «Мои записи».
#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnRecord {
    pub game_key: GameKey,
    /// `dodged://<network>/<GameKey>`: the address of the game.
    pub link: String,
    /// The number of the record, once the launcher has read it.
    pub game_id: Option<u64>,
    /// «№N · first 8 hex of the GameKey» (`catalog::record_tag`).
    pub tag: String,
    /// The title of the draft or the name of its folder.
    pub title: Option<String>,
    /// Known of a draft; the journal keeps no kind.
    pub kind: Option<OwnKind>,
}

/// «Мои записи»: the records the drafts under `root` are bound to, by their
/// titles, then the other records of the publish journal (`journal`: each
/// with its number, if read). Memory of this computer: TON is not scanned.
pub(super) fn own_records(
    root: &Path,
    journal: &BTreeMap<GameKey, Option<u64>>,
    network: i32,
) -> Vec<OwnRecord> {
    let mut records: Vec<OwnRecord> = Vec::new();
    let mut add = |game: GameKey, title: Option<String>, kind: Option<OwnKind>| {
        if records.iter().all(|known| known.game_key != game) {
            records.push(OwnRecord {
                game_key: game,
                link: ids::link(network, &game),
                game_id: journal.get(&game).copied().flatten(),
                tag: crate::catalog::record_tag(journal.get(&game).copied().flatten(), game),
                title,
                kind,
            });
        }
    };
    for (_, draft) in draft::all(root) {
        let Some(game) = draft.game_key else {
            continue;
        };
        let kind = if draft.list.is_some() {
            OwnKind::CuratorList
        } else if draft::launcher(&draft) {
            OwnKind::Launcher
        } else {
            OwnKind::Game
        };
        let folder = draft.folder.file_name().map(|name| name.to_string_lossy());
        let title = draft.page.map(|page| page.title).filter(|t| !t.is_empty());
        add(game, title.or(folder.map(Into::into)), Some(kind));
    }
    for game in journal.keys() {
        add(*game, None, None);
    }
    records.sort_by_cached_key(|r| (r.title.is_none(), r.title.clone(), r.game_key));
    records
}
