//! The objects of launcher releases: what a pass wants, fetched after it
//! with `busy` free, and the objects an install downloads, each through the
//! role `net` and checked.

use super::pass::Updater;
use crate::sources::store::{unrecorded, Store};
use anyhow::{ensure, Context, Result};
use dodged_ipc::ObjectSize;
use dodged_net::tree::read_object;
use dodged_package::{Hash, Manifest, Package, PackageFile, MAX_MANIFEST_BYTES};
use dodged_sdk_proto::ids::GameKey;
use std::path::PathBuf;
use std::time::Duration;

/// The root or the source listing of a version.
pub(super) const PEEK_LIMIT: Duration = Duration::from_secs(100);
/// One object of the release may take this long; the role itself gives
/// up earlier when no provider sends verified bytes.
pub(super) const FETCH_LIMIT: Duration = Duration::from_secs(2 * 3600);
/// One object of the sources of the own record's release, fetched after a
/// pass, with `busy` free, once a reviewer's approval of it counts or the
/// developer's path is open.
pub(super) const SOURCES_LIMIT: Duration = Duration::from_secs(10 * 60);

/// What a pass wants of a release ([`Updater::fetch_wanted`]).
#[derive(Clone, Copy)]
pub(super) enum Want {
    /// Its root and source listing, of this record.
    Peek(GameKey),
    /// Its root and source listing, of any launcher record: a parent in the
    /// history of a pass.
    Parent,
    /// Its sources: a release of the own record.
    Sources,
}

/// The root and the source listing of a release, checked.
pub(super) struct Peeked {
    pub(super) root: Manifest,
    pub(super) files: Vec<PackageFile>,
}

impl Updater {
    /// The objects the pass wanted, fetched with `busy` free: a rollback or
    /// an install does not wait for them. Got, they wake the next pass.
    pub(super) fn fetch_wanted(&self) {
        let wanted = self.wanted.lock().map(|mut w| std::mem::take(&mut *w));
        let mut got = false;
        for (manifest, want) in wanted.unwrap_or_default() {
            got |= match want {
                Want::Peek(record) => self.peek(record, &manifest, Some(PEEK_LIMIT)).is_ok(),
                Want::Parent => self.tip(&manifest, Some(PEEK_LIMIT)).is_ok(),
                Want::Sources => self.keep_sources(&manifest, SOURCES_LIMIT).is_ok(),
            };
        }
        if got {
            self.wake();
        }
    }

    pub(super) fn want(&self, manifest: Hash, want: Want) {
        if let Ok(mut wanted) = self.wanted.lock() {
            wanted.insert(manifest, want);
        }
    }

    /// [`Self::peek`] from the store only; what is not there is wanted.
    pub(super) fn peek_here(&self, record: GameKey, manifest: &Hash) -> Result<Peeked> {
        let peeked = self.peek(record, manifest, None);
        if peeked.is_err() {
            self.want(*manifest, Want::Peek(record));
        }
        peeked
    }

    /// The root of a launcher release and its source listing, checked;
    /// fetched when `limit` allows.
    fn peek(&self, record: GameKey, manifest: &Hash, limit: Option<Duration>) -> Result<Peeked> {
        let root = self.root(record, manifest, limit)?;
        let source = root.source().context("нет payload.source")?;
        let exact = ObjectSize::Exact(source.size);
        self.store(limit).have(&source.blake3, exact, manifest)?;
        let files = root
            .decode_source(&read_object(&self.source.objects, &source)?)?
            .files;
        Ok(Peeked { root, files })
    }

    /// The verified root of release `manifest`: a `launcher` manifest naming
    /// `record` (and so with its sources and a `version` of at most 32
    /// bytes, protocol §4: the parser's rules).
    fn root(&self, record: GameKey, manifest: &Hash, limit: Option<Duration>) -> Result<Manifest> {
        let bounded = ObjectSize::Bounded(MAX_MANIFEST_BYTES);
        let (root, _) = self.store(limit).have(manifest, bounded, manifest)?;
        let bytes = std::fs::read(root)?;
        let parsed = Manifest::decode_verified(manifest, &bytes)?;
        ensure!(
            parsed.kind == dodged_package::Kind::Launcher,
            "корень записи — не манифест вида launcher"
        );
        parsed
            .check_record(&record.0)
            .context("манифест назван другой записью")?;
        Ok(parsed)
    }

    /// The root, `content.json` and the packs and files of a release, each
    /// checked.
    pub(super) fn download(&self, record: GameKey, manifest: &Hash) -> Result<Package> {
        let parsed = self.root(record, manifest, Some(FETCH_LIMIT))?;
        let content = parsed.game().context("нет payload")?.content;
        let exact = ObjectSize::Exact(content.size);
        self.object(&content.blake3, exact, manifest, FETCH_LIMIT)?;
        let package = Package::new(parsed, &read_object(&self.source.objects, &content)?)?;
        for object in package.objects() {
            if object.blake3 != content.blake3 {
                let exact = ObjectSize::Exact(object.size);
                self.object(&object.blake3, exact, manifest, FETCH_LIMIT)?;
            }
        }
        Ok(package)
    }

    /// The role's store as the updater reads it: objects come through
    /// `Source::fetch` within `limit`; without it only the disk is read.
    pub(super) fn store(&self, limit: Option<Duration>) -> Store<'_> {
        Store {
            objects: &self.source.objects,
            extra: &[],
            fetch: &*self.source.fetch,
            used: &unrecorded,
            limit,
        }
    }

    /// A sealed object of the role's store: there already, or fetched
    /// within `limit` (delivery waits for it, `Source::fetch`).
    pub(super) fn object(
        &self,
        hash: &Hash,
        size: ObjectSize,
        root: &Hash,
        limit: Duration,
    ) -> Result<PathBuf> {
        Ok(self.store(Some(limit)).have(hash, size, root)?.0)
    }
}
