//! Release rules and alarms of the reference launcher (policy §2): when a new
//! release of a record may be enabled, what the player and the publisher are
//! warned about, and the links the publisher and the guardian sign on another
//! device. The rules are pure functions of a proven record read; the modules
//! above call them where a release is enabled. Nothing here reads TON, asks
//! the role or answers the interface. Choices and alarm baselines live in
//! `state/releases.json`.
//!
//! - Nothing of a game changes without the player's click (owner's decision
//!   11.11): a newer release of an installed game is only offered ([`offer`]),
//!   it is downloaded and installed by «Обновить». «Не сейчас» is remembered
//!   for that release; the installed one keeps running.
//! - A release is enabled as soon as a fresh proven read names it as
//!   current (owner's decision 15.11: no hold).
//! - A frozen record enables no new release (protocol §3.7).
//! - The release an update replaces is deleted: no previous version of a
//!   game is kept.

use anyhow::{anyhow, bail, ensure, Context, Result};
use dodged_package::Hash;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::body;
use dodged_ton::read::GameMutable;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tonlib_core::TonAddress;

/// How often the launcher reads the records of its library and journal:
/// well within `freshness::GAME_RELEASE`, the age at which a read stops
/// enabling a release.
pub const WATCH: Duration = Duration::from_secs(10 * 60);
/// The watch after a pass in which a record did not read (offline, a
/// liteserver that did not answer): a new release is not left unseen for
/// another [`WATCH`].
pub const RETRY: Duration = Duration::from_secs(60);
/// Value of a service message of a record — `Guard`, `Publish`, a change
/// of the record, a vote: the contract returns the rest with `Excess`
/// (protocol §3.2).
pub const SERVICE_VALUE: u64 = 50_000_000;

/// A proven read of a configured record.
#[derive(Clone, Debug)]
pub struct Read {
    pub game_id: u64,
    pub record: GameMutable,
    /// `gen_utime` of the block the state was proven in.
    pub at: u32,
}

impl Read {
    /// The current release: its manifest root and `activationAt`.
    pub fn current(&self) -> Option<(Hash, u32)> {
        let release = self.record.current.as_ref()?;
        Some((release.manifest_root().ok()?, release.activation_at))
    }

    /// The current release as [`Book::named`] keeps it: its root, hex, with
    /// its `releaseId` and `activationAt`.
    pub fn named(&self) -> Option<(String, (u32, u32))> {
        let release = self.record.current.as_ref()?;
        let (root, at) = self.current()?;
        Some((hex::encode(root), (release.release_id, at)))
    }
}

/// The releases of a record proven reads named current, by root (hex): their
/// `releaseId` and `activationAt`. A record in TON holds only its current
/// release, so the numbers of the earlier ones are known only from here.
pub type Named = BTreeMap<String, (u32, u32)>;

/// The player's choices for one record. Unknown fields of an earlier build
/// (`accepted`, `pinned`) are ignored.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    /// «Не сейчас»: the `releaseId` the player declined. That release is no
    /// longer offered loudly; the next one is.
    #[serde(default)]
    pub later: Option<u32>,
}

/// May a release of a record be enabled now.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Gate {
    Enable,
    /// The record is frozen: no new release is enabled (protocol §3.7).
    Frozen,
    /// No fresh proven read names this release as current.
    Unchecked,
}

impl Gate {
    /// The launcher's phrase for a release that stays off.
    pub fn message(&self) -> String {
        match self {
            Gate::Enable => "Релиз можно включить".to_owned(),
            Gate::Frozen => {
                "Запись заморожена в TON: новые релизы не включаются. Установленная версия остаётся."
                    .to_owned()
            }
            Gate::Unchecked => "Проверяем релиз в TON…".to_owned(),
        }
    }
}

/// «3 ч 05 мин», «12 мин».
pub fn duration(seconds: u32) -> String {
    let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
    if hours > 0 {
        format!("{hours} ч {minutes:02} мин")
    } else {
        format!("{minutes} мин")
    }
}

/// The one rule of policy §2: release `manifest` of a record may be enabled
/// when the last fresh proven read names it as current and the record is
/// not frozen.
pub fn gate(read: Option<&Read>, manifest: &Hash) -> Gate {
    let named = read.filter(|r| r.current().is_some_and(|(current, _)| &current == manifest));
    match named {
        None => Gate::Unchecked,
        Some(read) if read.record.frozen => Gate::Frozen,
        Some(_) => Gate::Enable,
    }
}

/// A newer release of an installed game, as its record names it. Nothing of
/// it is downloaded: the page offers «Обновить» and «Не сейчас».
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub release_id: u32,
    /// `activationAt`: the time of `Publish` or of the last unfreeze.
    pub published_at: u32,
    /// `Enable`: «Обновить»; `Frozen`: no.
    pub gate: Gate,
    /// Why the release stays off; none when it may be installed.
    pub message: Option<String>,
    /// «Не сейчас» was answered for this release.
    pub declined: bool,
}

/// The update `read` offers a game installed at release `installed`
/// (manifest and `releaseId`): its current release when it is another one and
/// newer. The same manifest published again is no update.
pub fn offer(read: &Read, installed: (&Hash, u32), choice: &Choice) -> Option<Offer> {
    let release = read.record.current.as_ref()?;
    let (manifest, published_at) = read.current()?;
    if &manifest == installed.0 || release.release_id <= installed.1 {
        return None;
    }
    let gate = gate(Some(read), &manifest);
    Some(Offer {
        release_id: release.release_id,
        published_at,
        message: (gate != Gate::Enable).then(|| gate.message()),
        gate,
        declined: choice.later == Some(release.release_id),
    })
}

// ---- alarms ----

/// What the alarms compare between two reads of a record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub publisher: String,
    pub guardian: String,
    pub invoice_key: String,
    pub price: String,
    pub pending_price: Option<(String, u32)>,
    /// The pending price in micro-USD₮ of a record priced in $; then
    /// `pending_price` holds only its fallback in GRAM. Absent in a book
    /// written before.
    #[serde(default)]
    pub pending_price_usd: Option<String>,
}

impl Snapshot {
    pub fn of(record: &GameMutable) -> Self {
        Self {
            publisher: record.keys.publisher.to_hex(),
            guardian: record.keys.guardian.to_hex(),
            invoice_key: record.invoice_key.to_str_radix(16),
            price: record.price.to_string(),
            pending_price: record
                .pending_price
                .as_ref()
                .map(|p| (p.price.to_string(), p.activation_at)),
            pending_price_usd: record
                .pending_price
                .as_ref()
                .filter(|p| p.price_usd > BigUint::ZERO)
                .map(|p| p.price_usd.to_string()),
        }
    }

    /// The pending price the alarm compares: in $ for a record priced in $
    /// (its fallback in GRAM follows the rate), in GRAM otherwise; with its
    /// unit (`true` — $), so equal numbers in $ and GRAM differ.
    fn pending(&self) -> Option<(bool, &str, u32)> {
        let (gram, from) = self.pending_price.as_ref()?;
        let usd = self.pending_price_usd.as_deref();
        Some((usd.is_some(), usd.unwrap_or(gram), *from))
    }

    /// The record sells something: a price or developer invoices.
    fn sells(&self) -> bool {
        self.price != "0" || self.invoice_key != "0"
    }
}

/// An alarm about a record (policy §2), kept until the player dismisses it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Alarm {
    Publisher {
        from: String,
        to: String,
    },
    Guardian {
        from: String,
        to: String,
    },
    PendingPrice {
        /// nanoGRAM; the fallback when `price_usd` is set.
        price: String,
        /// micro-USD₮, for a record priced in $.
        #[serde(rename = "priceUsd", default)]
        price_usd: Option<String>,
        /// Unix time the price starts at; `from` in a book written before.
        #[serde(rename = "startsAt", alias = "from")]
        starts_at: u32,
    },
    InvoiceKey,
}

/// Changes from `old` to `new` that warn the installer and the publisher:
/// a new publisher or guardian; for a record that sells, a new pending
/// price or another invoice key.
pub fn changes(old: &Snapshot, new: &Snapshot) -> Vec<Alarm> {
    let mut alarms = Vec::new();
    if old.publisher != new.publisher {
        alarms.push(Alarm::Publisher {
            from: old.publisher.clone(),
            to: new.publisher.clone(),
        });
    }
    if old.guardian != new.guardian {
        alarms.push(Alarm::Guardian {
            from: old.guardian.clone(),
            to: new.guardian.clone(),
        });
    }
    if old.sells() {
        if let Some((price, from)) = &new.pending_price {
            if old.pending() != new.pending() {
                alarms.push(Alarm::PendingPrice {
                    price: price.clone(),
                    price_usd: new.pending_price_usd.clone(),
                    starts_at: *from,
                });
            }
        }
        if old.invoice_key != new.invoice_key {
            alarms.push(Alarm::InvoiceKey);
        }
    }
    alarms
}

/// The publisher's side (policy §2): the current release of a record of the
/// publish journal that is not in it — «Это не вы? Заморозить».
pub fn foreign_release(read: &Read, published: &[Hash]) -> Option<Hash> {
    let (current, _) = read.current()?;
    (!published.is_empty() && !published.contains(&current)).then_some(current)
}

// ---- links signed on another device ----

/// The GameSale of a record: its account id is the GameKey.
pub fn sale(game: GameKey) -> TonAddress {
    TonAddress::new(0, tonlib_core::TonHash::from(game.0))
}

/// A `ton://transfer` link (QR or a TON Connect wallet) of a service message
/// to the record, for the wallet that has to sign it: the launcher holds no
/// key of the guardian (policy §2). `testnet` is the network of the
/// launcher, as the flag of the address in every link below.
pub fn transfer_link(
    game: GameKey,
    body: &tonlib_core::cell::ArcCell,
    testnet: bool,
) -> Result<String> {
    transfer_link_to(&sale(game), u128::from(SERVICE_VALUE), body, testnet)
}

/// A `ton://transfer` link of `amount` nanoGRAM with `body` to `to` (also
/// `Register` to StoreRoot, by the publisher wizard).
pub fn transfer_link_to(
    to: &TonAddress,
    amount: u128,
    body: &tonlib_core::cell::ArcCell,
    testnet: bool,
) -> Result<String> {
    use base64::Engine;
    let boc = dodged_ton::to_boc(body)?;
    Ok(format!(
        "ton://transfer/{}?amount={amount}&bin={}",
        to.to_base64_url_flags(false, testnet),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(boc)
    ))
}

/// «Это не вы? Заморозить»: `Guard{frozen: true}` for the guardian's device.
pub fn freeze_link(game: GameKey, testnet: bool) -> Result<String> {
    let guard = body::Guard {
        frozen: Some(true),
        ..Default::default()
    };
    let body = body::guard(dodged_ton::new_query_id(), &guard)?;
    transfer_link(game, &body, testnet)
}

/// A step of the guardian's rollback without a window (policy §2):
/// `Guard{frozen: true, publisher: new}` → the new publisher publishes the
/// previous `manifestHash` → unfreeze. The unfreeze is offered only once the
/// publisher changed since the first step.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "step", rename_all = "camelCase")]
pub enum WizardStep {
    Freeze { publisher: String },
    Publish { manifest: String },
    Unfreeze,
}

pub fn wizard_link(
    game: GameKey,
    step: &WizardStep,
    read: &Read,
    frozen_publisher: Option<&str>,
    testnet: bool,
) -> Result<String> {
    let query = dodged_ton::new_query_id();
    let body = match step {
        WizardStep::Freeze { publisher } => {
            let publisher =
                dodged_ton::parse_address(publisher.trim()).context("адрес нового издателя")?;
            ensure!(
                publisher.workchain == 0,
                "издатель — адрес в цепи 0 (EQ…/UQ…)"
            );
            ensure!(
                publisher != read.record.keys.publisher,
                "новый издатель совпадает с нынешним: смените ключ, который мог быть украден"
            );
            let guard = body::Guard {
                frozen: Some(true),
                publisher: Some(publisher),
                ..Default::default()
            };
            body::guard(query, &guard)?
        }
        WizardStep::Publish { manifest } => {
            let root: Hash = hex::decode(manifest.trim())
                .ok()
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(|| anyhow!("manifestHash — 64 hex-цифры"))?;
            body::publish(query, &root)?
        }
        WizardStep::Unfreeze => {
            ensure!(read.record.frozen, "запись не заморожена");
            let Some(before) = frozen_publisher else {
                bail!("сначала заморозьте запись со сменой издателя (шаг 1 мастера)");
            };
            ensure!(
                read.record.keys.publisher.to_hex() != before,
                "издатель ещё прежний: без смены издателя мастер не размораживает запись"
            );
            let guard = body::Guard {
                frozen: Some(false),
                ..Default::default()
            };
            body::guard(query, &guard)?
        }
    };
    transfer_link(game, &body, testnet)
}

// ---- saved choices, baselines and the publish journal ----

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(default)]
    choice: Choice,
    /// The record as last read: the baseline of [`changes`].
    #[serde(default)]
    seen: Option<Snapshot>,
    #[serde(default)]
    alarms: Vec<Alarm>,
    /// The publisher when the guardian wizard froze the record.
    #[serde(default)]
    frozen_publisher: Option<String>,
    /// Every release a proven read named current: «История» numbers them.
    #[serde(default)]
    named: Named,
}

#[derive(Default, Deserialize, Serialize)]
struct Saved {
    #[serde(default)]
    games: BTreeMap<GameKey, Entry>,
    /// Manifests this launcher published, per record (written by the
    /// publisher wizard of step P2).
    #[serde(default)]
    published: BTreeMap<GameKey, Vec<String>>,
}

/// The release state of the launcher: choices, alarms and the journal on
/// disk; the last proven read of each record in memory.
#[derive(Default)]
pub struct Book {
    path: Option<PathBuf>,
    saved: Saved,
    reads: BTreeMap<GameKey, (Read, Instant)>,
    /// Tests of the download and install paths read no TON: an unread game
    /// passes there unless a test of the gate asks for the real rule.
    #[cfg(test)]
    pub strict: bool,
}

impl Book {
    pub fn open(path: PathBuf) -> Self {
        let saved = dodged_core::load_json(&path).unwrap_or_default();
        Self {
            path: Some(path),
            saved,
            reads: BTreeMap::new(),
            #[cfg(test)]
            strict: false,
        }
    }

    fn save(&self) -> Result<()> {
        match &self.path {
            Some(path) => dodged_core::atomic_json(path, &self.saved),
            None => Ok(()),
        }
    }

    /// A new proven read of `game`: the alarms of its changes are kept. Returns
    /// `Ok(false)` when a read of an earlier block than the last one is ignored:
    /// reads of one record run from several places at once and may finish late.
    pub fn note(&mut self, game: GameKey, read: Read) -> Result<bool> {
        let last = self.reads.get(&game).map(|(last, _)| last.at);
        if last.is_some_and(|last| read.at < last) {
            return Ok(false);
        }
        let now = Snapshot::of(&read.record);
        let entry = self.saved.games.entry(game).or_default();
        let named = read.named();
        let new_name = named.is_some_and(|(root, it)| entry.named.insert(root, it) != Some(it));
        if entry.seen.as_ref() != Some(&now) || new_name {
            if let Some(old) = &entry.seen {
                for alarm in changes(old, &now) {
                    if !entry.alarms.contains(&alarm) {
                        entry.alarms.push(alarm);
                    }
                }
            }
            entry.seen = Some(now);
            self.save()?;
        }
        self.reads.insert(game, (read, Instant::now()));
        Ok(true)
    }

    /// Tests without TON: see [`Book::strict`].
    #[cfg(test)]
    pub fn lenient(&self, game: GameKey) -> bool {
        !self.strict && !self.reads.contains_key(&game)
    }

    /// The last proven read of `game` while it is fresh.
    pub fn read(&self, game: GameKey) -> Option<&Read> {
        self.reads
            .get(&game)
            .filter(|(_, at)| at.elapsed() < crate::freshness::GAME_RELEASE)
            .map(|(read, _)| read)
    }

    /// The last proven read of `game`, however old: for display only.
    pub fn last_read(&self, game: GameKey) -> Option<&Read> {
        self.reads.get(&game).map(|(read, _)| read)
    }

    pub fn choice(&self, game: GameKey) -> Choice {
        self.saved
            .games
            .get(&game)
            .map(|entry| entry.choice.clone())
            .unwrap_or_default()
    }

    /// The releases of `game` proven reads named current: see [`Named`].
    pub fn named(&self, game: GameKey) -> Named {
        let entry = self.saved.games.get(&game);
        entry.map(|entry| entry.named.clone()).unwrap_or_default()
    }

    pub fn alarms(&self, game: GameKey) -> Vec<Alarm> {
        self.saved
            .games
            .get(&game)
            .map(|entry| entry.alarms.clone())
            .unwrap_or_default()
    }

    /// «Не сейчас» for release `release_id` of `game`.
    pub fn decline(&mut self, game: GameKey, release_id: u32) -> Result<()> {
        self.saved.games.entry(game).or_default().choice.later = Some(release_id);
        self.save()
    }

    pub fn dismiss(&mut self, game: GameKey) -> Result<()> {
        if let Some(entry) = self.saved.games.get_mut(&game) {
            entry.alarms.clear();
        }
        self.save()
    }

    pub fn frozen_publisher(&self, game: GameKey) -> Option<String> {
        self.saved.games.get(&game)?.frozen_publisher.clone()
    }

    /// Step 1 of the guardian wizard remembers who published before it.
    pub fn wizard_froze(&mut self, game: GameKey, publisher: String) -> Result<()> {
        self.saved.games.entry(game).or_default().frozen_publisher = Some(publisher);
        self.save()
    }

    /// A removed game forgets its choices; its alarms go with it.
    pub fn forget(&mut self, game: GameKey) -> Result<()> {
        self.reads.remove(&game);
        if self.saved.games.remove(&game).is_some() {
            self.save()?;
        }
        Ok(())
    }

    /// The publish journal: the publisher wizard records here every
    /// `Publish` before it is signed.
    pub fn journal_publish(&mut self, game: GameKey, manifest: Hash) -> Result<()> {
        let entry = self.saved.published.entry(game).or_default();
        let manifest = hex::encode(manifest);
        if !entry.contains(&manifest) {
            entry.push(manifest);
            self.save()?;
        }
        Ok(())
    }

    pub fn published(&self, game: GameKey) -> Vec<Hash> {
        self.saved
            .published
            .get(&game)
            .into_iter()
            .flatten()
            .filter_map(|hex| hex::decode(hex).ok()?.try_into().ok())
            .collect()
    }

    /// Records of the publish journal.
    pub fn journal_games(&self) -> Vec<GameKey> {
        self.saved.published.keys().copied().collect()
    }
}

#[cfg(test)]
pub(crate) mod tests;
