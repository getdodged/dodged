//! Tests of the PackStore: writes and reopen, validate and repair, kills at
//! every step of seal and create, partial import from pieces of installed
//! packs, hashing exactly once.

use super::object::{append_wal, build_outboard, write_at};
use super::*;
use std::{
    io::Write,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

thread_local! {
    pub(super) static HASHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

fn test_path(prefix: &str) -> PathBuf {
    let serial = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "dodged-packstore-{prefix}-{}-{serial}",
        std::process::id()
    ))
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn temp_store() -> (TempDir, PackStore) {
    let path = test_path("case");
    fs::create_dir_all(&path).unwrap();
    let dir = TempDir(path.clone());
    let store = PackStore::open(path).unwrap().with_free_space_reserve(0);
    (dir, store)
}
/// The complete bao tree of `data`, as a peer would send it.
fn tree_file(dir: &Path, data: &[u8]) -> Result<PathBuf> {
    let (source, tree) = (dir.join("tree-source"), dir.join("tree.obao"));
    fs::write(&source, data)?;
    let id = ObjectId::from(blake3::hash(data));
    ensure!(build_outboard(
        File::open(&source)?,
        data.len() as u64,
        &tree,
        id
    )?);
    Ok(tree)
}
#[test]
fn writes_reopens_and_serves_readonly() -> Result<()> {
    let (dir, store) = temp_store();
    let data = vec![7u8; GROUP_SIZE as usize * 2 + 3];
    let id = ObjectId::from(blake3::hash(&data));
    store.create(id, data.len() as u64)?;
    store.write_range(id, 0, &data[..GROUP_SIZE as usize])?;
    assert_eq!(store.status(id)?.state, ObjectState::Partial);
    store.write_range(id, GROUP_SIZE, &data[GROUP_SIZE as usize..])?;
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    assert_eq!(store.read_range(id, ByteRange::new(0, 7)?)?, vec![7u8; 7]);
    assert_eq!(
        fs::metadata(sealed_object_path(&dir.0, id))?.len(),
        data.len() as u64
    );
    drop(store);
    let reopened = PackStore::open(dir.0.clone())
        .unwrap()
        .with_free_space_reserve(0);
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    Ok(())
}
/// A `validate` that fails (the damaged pack is installed and cannot be
/// repaired here) leaves the map as it was: no "complete with holes".
#[test]
fn failed_validate_keeps_the_map() -> Result<()> {
    let (dir, _) = temp_store();
    let library = dir.0.join("library");
    fs::create_dir_all(&library)?;
    let store = PackStore::open_with_library(dir.0.join("cache"), Some(library.clone()))?
        .with_free_space_reserve(0);
    let data = vec![5u8; GROUP_SIZE as usize * 2];
    let id = ObjectId::from(blake3::hash(&data));
    store.create(id, data.len() as u64)?;
    store.write_range(id, 0, &data)?;
    let installed = sealed_object_path(&library, id);
    fs::rename(sealed_object_path(&dir.0.join("cache"), id), &installed)?;
    assert!(store.commit_install(id)?);
    write_at(&installed, GROUP_SIZE + 1, &[0xee])?;
    assert!(store.validate(id).is_err());
    let status = store.status(id)?;
    assert_eq!(status.state, ObjectState::Complete);
    assert_eq!(status.verified_bytes, data.len() as u64);
    assert_eq!(
        store.verified_ranges(id)?,
        vec![ByteRange::new(0, 2 * GROUP_SIZE)?]
    );
    Ok(())
}
/// A store of two libraries: a placed object goes to the cache of its
/// library and, installed there, is served from that library; reopened, the
/// store finds it again.
#[test]
fn a_placed_object_lives_in_the_store_of_its_library() -> Result<()> {
    let (dir, _) = temp_store();
    let roots = ["default", "added"].map(|name| {
        let root = dir.0.join(name);
        (root.join("downloads"), Some(root.join("packs")))
    });
    for (_, library) in &roots {
        fs::create_dir_all(library.as_ref().unwrap())?;
    }
    let store = PackStore::open_roots(roots.to_vec())?.with_free_space_reserve(0);
    let data = vec![6u8; GROUP_SIZE as usize * 2];
    let id = ObjectId::from(blake3::hash(&data));
    assert!(store.place(id, 2).is_err(), "no third library");
    store.place(id, 1)?;
    store.create(id, data.len() as u64)?;
    store.write_range(id, 0, &data)?;
    let (cache, library) = (&roots[1].0, roots[1].1.as_ref().unwrap());
    assert!(sealed_object_path(cache, id).is_file());
    assert!(!sealed_object_path(&roots[0].0, id).exists());
    let installed = sealed_object_path(library, id);
    fs::rename(sealed_object_path(cache, id), &installed)?;
    assert!(store.commit_install(id)?);
    assert_eq!(store.read_range(id, ByteRange::new(0, 4)?)?, vec![6; 4]);
    drop(store);
    let reopened = PackStore::open_roots(roots.to_vec())?.with_free_space_reserve(0);
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    assert_eq!(reopened.read_range(id, ByteRange::new(0, 4)?)?, vec![6; 4]);
    Ok(())
}
#[test]
fn validate_reports_and_repairs_corrupt_group() -> Result<()> {
    let (dir, store) = temp_store();
    let data = vec![3u8; GROUP_SIZE as usize * 2];
    let id = ObjectId::from(blake3::hash(&data));
    store.create(id, data.len() as u64)?;
    store.write_range(id, 0, &data)?;
    let path = ObjectPaths::new(&dir.0, id).pack;
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.seek(SeekFrom::Start(GROUP_SIZE + 5))?;
    file.write_all(&[8u8; 4])?;
    file.sync_all()?;
    let report = store.validate(id)?;
    assert_eq!(report.corrupt_ranges.len(), 1);
    store.write_range(id, GROUP_SIZE, &data[GROUP_SIZE as usize..])?;
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    Ok(())
}

#[test]
fn validate_repairs_ten_corrupt_groups() -> Result<()> {
    let (dir, store) = temp_store();
    let group_count = 11usize;
    let data = (0..group_count * GROUP_SIZE as usize)
        .map(|index| (index as u8).wrapping_mul(17))
        .collect::<Vec<_>>();
    let id = ObjectId::from(blake3::hash(&data));
    store.create(id, data.len() as u64)?;
    store.write_range(id, 0, &data)?;
    let path = ObjectPaths::new(&dir.0, id).pack;
    let mut file = OpenOptions::new().write(true).open(path)?;
    for index in 0..10u64 {
        file.seek(SeekFrom::Start(index * GROUP_SIZE + 3))?;
        file.write_all(&[0xa5, 0x5a, 0x3c])?;
    }
    file.sync_all()?;

    let report = store.validate(id)?;
    assert_eq!(report.corrupt_ranges.len(), 10);
    assert_eq!(store.status(id)?.state, ObjectState::Partial);
    for index in 0..10usize {
        store.write_range(
            id,
            index as u64 * GROUP_SIZE,
            &data[index * GROUP_SIZE as usize..(index + 1) * GROUP_SIZE as usize],
        )?;
    }
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    assert_eq!(
        store.read_range(id, ByteRange::new(0, data.len() as u64)?)?,
        data
    );
    Ok(())
}

/// Five kill/reopen cycles: every write after the last checkpoint is
/// recovered from WAL ranges, and a WAL range whose data never reached
/// the file is rejected by the recheck.
#[test]
fn resume_after_wal_reopen_five_cycles() -> Result<()> {
    let (dir, _initial) = temp_store();
    let data = (0..(6 * GROUP_SIZE as usize))
        .map(|index| (index as u8).wrapping_add(31))
        .collect::<Vec<_>>();
    let id = ObjectId::from(blake3::hash(&data));
    let paths = ObjectPaths::new(&dir.0, id);
    {
        let store = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
        store.create(id, data.len() as u64)?;
        // Recovery checks against the tree, as after `import_partial`.
        fs::copy(tree_file(&dir.0, &data)?, &paths.obao)?;
    }
    for cycle in 0..5usize {
        let store = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
        let offset = cycle as u64 * GROUP_SIZE;
        store.write_range(
            id,
            offset,
            &data[cycle * GROUP_SIZE as usize..(cycle + 1) * GROUP_SIZE as usize],
        )?;
        // Reserved but never written: must not survive recovery.
        append_wal(
            &paths.wal,
            ByteRange {
                start: 5 * GROUP_SIZE,
                end: 6 * GROUP_SIZE,
            },
        )?;
        drop(store);

        let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
        let recovered = reopened.status(id)?;
        assert_eq!(recovered.verified_bytes, (cycle + 1) as u64 * GROUP_SIZE);
        assert_eq!(recovered.state, ObjectState::Partial);
    }

    let store = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    store.write_range(id, 5 * GROUP_SIZE, &data[5 * GROUP_SIZE as usize..])?;
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    Ok(())
}
/// R2.1: a kill before the checkpoint of a seal (before or after its
/// rename) or of `validate` (after its rename) keeps the pack: reopening
/// finishes the seal or keeps the object complete.
#[test]
fn kill_at_every_seal_and_validate_step_keeps_the_pack() -> Result<()> {
    let data = (0..3 * GROUP_SIZE as usize)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let id = ObjectId::from(blake3::hash(&data));
    let last = ByteRange::new(2 * GROUP_SIZE, 3 * GROUP_SIZE)?;
    for renamed in [false, true] {
        let (dir, store) = temp_store();
        let paths = ObjectPaths::new(&dir.0, id);
        store.create(id, last.end)?;
        store.write_range(id, 0, &data[..last.start as usize])?;
        let (state, wal) = (fs::read(&paths.state)?, fs::read(&paths.wal)?);
        store.write_range(id, last.start, &data[last.start as usize..])?;
        drop(store);
        // The files as a kill before the checkpoint of the seal leaves them.
        fs::write(&paths.state, state)?;
        fs::write(&paths.wal, wal)?;
        append_wal(&paths.wal, last)?;
        if !renamed {
            fs::rename(&paths.pack, &paths.part)?;
        }
        let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
        assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
        assert_eq!(reopened.read_range(id, ByteRange::new(0, last.end)?)?, data);
    }

    let (dir, store) = temp_store();
    let paths = ObjectPaths::new(&dir.0, id);
    store.create(id, last.end)?;
    store.write_range(id, 0, &data)?;
    write_at(&paths.pack, GROUP_SIZE + 1, &[0xee])?;
    let complete = fs::read(&paths.state)?;
    assert_eq!(store.validate(id)?.corrupt_ranges.len(), 1);
    drop(store);
    fs::write(&paths.state, complete)?;
    let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    assert_eq!(reopened.validate(id)?.corrupt_ranges.len(), 1);
    let repaired = GROUP_SIZE as usize..2 * GROUP_SIZE as usize;
    reopened.write_range(id, GROUP_SIZE, &data[repaired])?;
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    Ok(())
}
/// R2.9: files of a kill inside `create` (no `.state`) never block the
/// hash. R2.12: an existing object needs no free space a second time.
#[test]
fn orphans_of_a_killed_create_are_replaced() -> Result<()> {
    let (dir, store) = temp_store();
    let id = ObjectId::from(blake3::hash(b"orphan"));
    fs::write(ObjectPaths::new(&dir.0, id).part, b"left by a kill")?;
    assert_eq!(store.create(id, GROUP_SIZE)?.verified_bytes, 0);
    drop(store);
    let orphan = ObjectPaths::new(&dir.0, ObjectId::from(blake3::hash(b"other")));
    fs::write(&orphan.part, b"x")?;
    fs::write(&orphan.obao, b"x")?;
    // A temporary tree of `import_from_base` goes even beside a `.state`.
    let tree = dir.0.join(format!("{}.7.obao.in", id.hex()));
    fs::write(&tree, b"x")?;
    let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(u64::MAX);
    assert!(!orphan.part.exists() && !orphan.obao.exists() && !tree.exists());
    assert_eq!(reopened.create(id, GROUP_SIZE)?.size, GROUP_SIZE);
    Ok(())
}
/// R2.3: `create` preallocates a fresh 4 GiB object, so the last group
/// is written at once. Run with `cargo test --release -p dodged-net
/// --lib preallocated -- --ignored --nocapture`.
#[test]
#[ignore = "writes 4 GiB of zeros to the temp directory; run explicitly"]
fn preallocated_object_takes_far_write_at_once() -> Result<()> {
    const SIZE: u64 = 4 << 30;
    let (_dir, store) = temp_store();
    let id = ObjectId::from(blake3::hash(b"preallocated"));
    let started = Instant::now();
    store.create(id, SIZE)?;
    let preallocation = started.elapsed();
    let started = Instant::now();
    store.write_range(id, SIZE - GROUP_SIZE, &[1; GROUP_SIZE as usize])?;
    let far_write = started.elapsed();
    store.remove(id);
    println!("4 GiB: preallocation {preallocation:?}, last group {far_write:?}");
    assert!(far_write < Duration::from_millis(200), "{far_write:?}");
    Ok(())
}
/// R2.3: a kill before or during preallocation leaves a partial object;
/// the next `create` preallocates again and keeps written groups.
#[test]
fn preallocation_after_a_kill_keeps_written_groups() -> Result<()> {
    let (dir, store) = temp_store();
    let data = vec![9u8; 2 * GROUP_SIZE as usize];
    let id = ObjectId::from(blake3::hash(&data));
    store.register(id, data.len() as u64)?;
    // Recovery checks against the tree, as after `import_partial`.
    fs::copy(tree_file(&dir.0, &data)?, ObjectPaths::new(&dir.0, id).obao)?;
    drop(store);
    let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    reopened.create(id, data.len() as u64)?;
    reopened.write_range(id, GROUP_SIZE, &data[GROUP_SIZE as usize..])?;
    drop(reopened);
    let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    reopened.create(id, data.len() as u64)?;
    let last = ByteRange::new(GROUP_SIZE, 2 * GROUP_SIZE)?;
    assert_eq!(reopened.read_range(id, last)?, &data[GROUP_SIZE as usize..]);
    reopened.write_range(id, 0, &data[..GROUP_SIZE as usize])?;
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    Ok(())
}
#[test]
fn unreadable_state_is_discarded_on_open() -> Result<()> {
    let (dir, store) = temp_store();
    let id = ObjectId::from(blake3::hash(b"stale"));
    store.create(id, GROUP_SIZE)?;
    drop(store);
    let paths = ObjectPaths::new(&dir.0, id);
    fs::write(&paths.state, b"{\"version\":1}")?;
    let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    assert!(reopened.status(id).is_err());
    assert!(!paths.part.exists());
    assert_eq!(reopened.create(id, GROUP_SIZE)?.verified_bytes, 0);
    Ok(())
}
/// §5 import_partial: release 2 differs from release 1 in one 16 KiB
/// group; with the tree of release 2 every other group comes from the
/// old pack. A tree that does not chain to the root is refused.
#[test]
fn partial_import_keeps_matching_groups_by_bao_tree() -> Result<()> {
    let old = (0..20 * GROUP_SIZE as usize + 100)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>();
    let (dir, store) = temp_library(&[&old])?;
    let mut new = old.clone();
    new[7 * GROUP_SIZE as usize + 9] ^= 0xff;
    let source = [piece(&old, 0, 0, old.len())];
    let id = ObjectId::from(blake3::hash(&new));
    let tree = tree_file(&dir.0, &new)?;

    let mut forged = fs::read(&tree)?;
    forged[100] ^= 1;
    let forged_path = dir.0.join("forged.obao");
    fs::write(&forged_path, &forged)?;
    let size = new.len() as u64;
    assert!(store
        .import_partial(id, size, &source, &forged_path)
        .is_err());
    assert!(
        store.status(id).is_err(),
        "nothing created from a forged tree"
    );

    let status = store.import_partial(id, size, &source, &tree)?;
    assert_eq!(status.verified_bytes, size - GROUP_SIZE);
    assert_eq!(
        store.verified_ranges(id)?,
        vec![
            ByteRange::new(0, 7 * GROUP_SIZE)?,
            ByteRange::new(8 * GROUP_SIZE, size)?
        ]
    );
    let changed = 7 * GROUP_SIZE as usize..8 * GROUP_SIZE as usize;
    store.write_range(id, changed.start as u64, &new[changed])?;
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    assert_eq!(store.read_range(id, ByteRange::new(0, size)?)?, new);
    Ok(())
}
/// A store whose library holds `packs` installed.
fn temp_library(packs: &[&Vec<u8>]) -> Result<(TempDir, PackStore)> {
    let dir = TempDir(test_path("update"));
    let library = dir.0.join("library");
    fs::create_dir_all(&library)?;
    for pack in packs {
        let id = ObjectId::from(blake3::hash(pack));
        fs::write(sealed_object_path(&library, id), pack)?;
    }
    let store = open_cache(&dir.0)?;
    Ok((dir, store))
}
/// The store of [`temp_library`], opened as after a restart.
fn open_cache(dir: &Path) -> Result<PackStore> {
    let store = PackStore::open_with_library(dir.join("cache"), Some(dir.join("library")))?;
    Ok(store.with_free_space_reserve(0))
}
/// Bytes that repeat neither inside a pack nor between packs.
fn noise(seed: u32, len: usize) -> Vec<u8> {
    let salt = seed.wrapping_mul(0x9e37_79b9);
    (0..len as u32)
        .map(|index| ((index ^ salt).wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect()
}
fn piece(pack: &[u8], from: usize, to: usize, len: usize) -> BasePiece {
    BasePiece {
        pack: *blake3::hash(pack).as_bytes(),
        from: from as u64,
        to: to as u64,
        len: len as u64,
    }
}
fn ranges(ranges: &[(usize, usize)]) -> Vec<ByteRange> {
    let range = |&(start, end): &(usize, usize)| ByteRange {
        start: start as u64,
        end: end as u64,
    };
    ranges.iter().map(range).collect()
}
/// Writes every group the map lacks, as a download does; the bytes written.
fn fetch_missing(store: &PackStore, id: ObjectId, data: &[u8]) -> Result<u64> {
    let (mut gaps, mut at) = (Vec::new(), 0);
    for range in store.verified_ranges(id)? {
        gaps.push(at..range.start as usize);
        at = range.end as usize;
    }
    gaps.push(at..data.len());
    let mut fetched = 0;
    for gap in gaps.into_iter().filter(|gap| !gap.is_empty()) {
        fetched += gap.len() as u64;
        store.write_range(id, gap.start as u64, &data[gap])?;
    }
    Ok(fetched)
}
const G: usize = GROUP_SIZE as usize;

/// A new pack of four pieces of two installed packs and two runs of new
/// bytes: 5000 B inside group 4, and 2 groups with 700 B inside groups
/// 10–12. The pieces start and end inside groups; the second and the third
/// meet inside group 9.
struct Update {
    dir: TempDir,
    store: PackStore,
    new: Vec<u8>,
    id: ObjectId,
    pieces: Vec<BasePiece>,
    tree: PathBuf,
}
impl Update {
    /// What the pieces verify: all but group 4 and groups 10–12.
    fn verified(&self) -> Vec<ByteRange> {
        ranges(&[(0, 4 * G), (5 * G, 10 * G), (13 * G, self.new.len())])
    }
    fn is_whole(&self, store: &PackStore) -> Result<()> {
        let size = self.new.len() as u64;
        ensure!(store.status(self.id)?.state == ObjectState::Complete);
        ensure!(store.read_range(self.id, ByteRange::new(0, size)?)? == self.new);
        ensure!(store.validate(self.id)?.corrupt_ranges.is_empty());
        Ok(())
    }
    /// The same folders with the store closed and opened again.
    fn reopened(self) -> Result<Self> {
        let Update { store, .. } = self;
        drop(store);
        Ok(Update {
            store: open_cache(&self.dir.0)?,
            ..self
        })
    }
}
fn update() -> Result<Update> {
    let (a, b) = (noise(1, 8 * G + 11), noise(2, 9 * G));
    let (dir, store) = temp_library(&[&a, &b])?;
    let parts: [(Option<&Vec<u8>>, usize, usize); 6] = [
        (Some(&a), 3 * G + 100, 4 * G),
        (None, 3, 5000),
        (Some(&b), G, 5 * G),
        (Some(&a), 0, G + 300),
        (None, 4, 2 * G + 700),
        (Some(&b), 6 * G + 7, 2 * G + 50),
    ];
    let (mut new, mut pieces) = (Vec::new(), Vec::new());
    for (pack, from, len) in parts {
        match pack {
            Some(pack) => {
                pieces.push(piece(pack, from, new.len(), len));
                new.extend_from_slice(&pack[from..from + len]);
            }
            None => new.extend(noise(from as u32, len)),
        }
    }
    assert_eq!(new.len(), 14 * G + 6050);
    let tree = tree_file(&dir.0, &new)?;
    Ok(Update {
        id: ObjectId::from(blake3::hash(&new)),
        dir,
        store,
        new,
        pieces,
        tree,
    })
}

/// A new pack is put together from pieces of two installed packs: every
/// group the pieces cover whole is verified without a download, and what is
/// fetched is the new bytes rounded out to their groups. Touching pieces of
/// different packs cover the group they meet in.
#[test]
fn new_pack_is_built_from_pieces_of_two_installed_packs() -> Result<()> {
    let update = update()?;
    let (store, id, size) = (&update.store, update.id, update.new.len() as u64);
    let status = store.import_partial(id, size, &update.pieces, &update.tree)?;
    assert_eq!(store.verified_ranges(id)?, update.verified());
    assert_eq!(status.verified_bytes, size - 4 * GROUP_SIZE);
    assert_eq!(status.state, ObjectState::Partial);
    // 5000 + 33468 new bytes cost 4 groups: 27068 bytes at the group edges.
    assert_eq!(fetch_missing(store, id, &update.new)?, 4 * GROUP_SIZE);
    update.is_whole(store)?;
    // The pieces in another order give the same map.
    let (again, mut pieces) = (self::update()?, update.pieces.clone());
    pieces.reverse();
    again.store.import_partial(id, size, &pieces, &again.tree)?;
    assert_eq!(again.store.verified_ranges(id)?, update.verified());
    Ok(())
}

/// Pieces that cover the whole object seal it without a download.
#[test]
fn pieces_of_the_whole_object_seal_it() -> Result<()> {
    let (a, b) = (noise(1, 2 * G + 5), noise(2, 3 * G));
    let (dir, store) = temp_library(&[&a, &b])?;
    let new = [&b[G..], &a[..]].concat();
    let pieces = [piece(&b, G, 0, 2 * G), piece(&a, 0, 2 * G, a.len())];
    let (id, size) = (ObjectId::from(blake3::hash(&new)), new.len() as u64);
    let status = store.import_partial(id, size, &pieces, &tree_file(&dir.0, &new)?)?;
    assert_eq!(status.state, ObjectState::Complete);
    assert_eq!(store.read_range(id, ByteRange::new(0, size)?)?, new);
    Ok(())
}

/// A piece is a hint. One whose bytes are not the bytes of the new pack
/// verifies nothing and its groups are fetched; a true piece beside it
/// loses the groups it shares with it. The object is whole all the same.
#[test]
fn false_piece_verifies_nothing_and_is_fetched() -> Result<()> {
    let update = update()?;
    let (store, id, size) = (&update.store, update.id, update.new.len() as u64);
    let mut pieces = update.pieces.clone();
    // The second and the fourth piece one byte off in their packs, and a
    // piece of an installed pack over the new bytes of groups 10–12.
    pieces[1].from += 1;
    pieces[3].from -= 1;
    let over_new = BasePiece {
        from: 0,
        to: 10 * GROUP_SIZE + 5300,
        len: 2 * GROUP_SIZE + 700,
        ..pieces[0]
    };
    pieces.insert(3, over_new);
    let status = store.import_partial(id, size, &pieces, &update.tree)?;
    // The first piece stays. The third is true, but it covers no group
    // whole: groups 9 and 10 are its neighbours' too.
    assert_eq!(store.verified_ranges(id)?, ranges(&[(0, 4 * G)]));
    assert_eq!(status.verified_bytes, 4 * GROUP_SIZE);
    assert_eq!(
        fetch_missing(store, id, &update.new)?,
        size - 4 * GROUP_SIZE
    );
    update.is_whole(store)?;

    // Nothing but a false piece: an object without verified groups.
    let other = self::update()?;
    let lie = [piece(&noise(1, 8 * G + 11), 0, 0, 8 * G)];
    let status = other.store.import_partial(id, size, &lie, &other.tree)?;
    assert_eq!(status.verified_bytes, 0);
    assert_eq!(fetch_missing(&other.store, id, &update.new)?, size);
    update.is_whole(&other.store)
}

/// A piece of a pack that is not installed, a piece beyond the end of its
/// pack and a piece that does not fit the object are skipped without an
/// error; the pieces around them are taken.
#[test]
fn pieces_that_cannot_be_taken_are_skipped() -> Result<()> {
    let update = update()?;
    let (store, id, size) = (&update.store, update.id, update.new.len() as u64);
    let installed = update.pieces[0];
    let at = |from: u64, to: u64, len: u64| BasePiece {
        from,
        to,
        len,
        ..installed
    };
    let absent = BasePiece {
        pack: [0x77; 32],
        ..update.pieces[1]
    };
    let source = 8 * GROUP_SIZE + 11;
    let pieces = [
        absent,
        update.pieces[0],
        update.pieces[2],
        update.pieces[3],
        // One byte more than its pack holds, and wholly behind its end.
        at(source - GROUP_SIZE + 1, 4 * GROUP_SIZE, GROUP_SIZE),
        at(source, 4 * GROUP_SIZE, GROUP_SIZE),
        // Beyond the object, empty, and ranges that overflow.
        at(0, size - 1, 2),
        at(0, size, 1),
        at(0, 4 * GROUP_SIZE, 0),
        at(0, u64::MAX, 2),
        at(u64::MAX, 4 * GROUP_SIZE, 2),
    ];
    let status = store.import_partial(id, size, &pieces, &update.tree)?;
    // Without the second piece the third covers no group whole.
    assert_eq!(
        store.verified_ranges(id)?,
        ranges(&[(0, 4 * G), (13 * G, update.new.len())])
    );
    assert_eq!(status.state, ObjectState::Partial);
    fetch_missing(store, id, &update.new)?;
    update.is_whole(store)?;

    // No piece can be taken: the object is registered and fetched whole.
    let other = self::update()?;
    let status = other
        .store
        .import_partial(id, size, &[absent], &other.tree)?;
    assert_eq!(status.verified_bytes, 0);
    assert_eq!(fetch_missing(&other.store, id, &update.new)?, size);
    update.is_whole(&other.store)?;

    // Self-referencing piece (`pack: id.0`) is skipped cleanly without self-lock.
    let self_ref_dir = self::update()?;
    let status = self_ref_dir.store.import_partial(
        id,
        size,
        &[BasePiece {
            pack: id.0,
            from: 0,
            to: 0,
            len: GROUP_SIZE,
        }],
        &self_ref_dir.tree,
    )?;
    assert_eq!(status.verified_bytes, 0);
    Ok(())
}

/// The store closes while the pieces are being written: the map was not
/// touched, so the object comes back without a verified group, whatever its
/// `.part` holds, and the import runs again.
#[test]
fn close_while_pieces_are_written_then_import_again() -> Result<()> {
    let update = update()?;
    let (id, size) = (update.id, update.new.len() as u64);
    let paths = ObjectPaths::new(&update.dir.0.join("cache"), id);
    // As a kill leaves it: the tree in place, the first piece written, the
    // second half-way, and stray bytes where the third belongs.
    update.store.register(id, size)?;
    fs::copy(&update.tree, &paths.obao)?;
    write_at(&paths.part, 0, &update.new[..4 * G])?;
    write_at(
        &paths.part,
        4 * GROUP_SIZE + 5000,
        &update.new[4 * G + 5000..7 * G],
    )?;
    write_at(&paths.part, 9 * GROUP_SIZE + 5000, &[0xee; 999])?;
    let update = update.reopened()?;
    let store = &update.store;
    let status = store.status(id)?;
    assert_eq!(
        (status.state, status.verified_bytes),
        (ObjectState::Partial, 0)
    );
    store.import_partial(id, size, &update.pieces, &update.tree)?;
    assert_eq!(store.verified_ranges(id)?, update.verified());
    assert_eq!(fetch_missing(store, id, &update.new)?, 4 * GROUP_SIZE);
    update.is_whole(store)
}

/// The store closes in the middle of the download that follows the import:
/// the groups of the pieces are in the map, a group fetched since comes
/// back from the WAL, a second import changes nothing, and the rest is
/// fetched.
#[test]
fn close_in_the_download_after_an_import_then_resume() -> Result<()> {
    let update = update()?;
    let (id, size) = (update.id, update.new.len() as u64);
    let paths = ObjectPaths::new(&update.dir.0.join("cache"), id);
    let store = &update.store;
    store.import_partial(id, size, &update.pieces, &update.tree)?;
    // Group 11 arrives; group 12 is reserved in the WAL and never written.
    store.write_range(id, 11 * GROUP_SIZE, &update.new[11 * G..12 * G])?;
    append_wal(
        &paths.wal,
        ByteRange::new(12 * GROUP_SIZE, 13 * GROUP_SIZE)?,
    )?;
    let update = update.reopened()?;
    let store = &update.store;
    let mut verified = update.verified();
    verified.insert(2, ByteRange::new(11 * GROUP_SIZE, 12 * GROUP_SIZE)?);
    assert_eq!(store.verified_ranges(id)?, verified);
    // The map is in use: an import leaves it alone.
    let status = store.import_partial(id, size, &update.pieces, &update.tree)?;
    assert_eq!(status.verified_bytes, size - 3 * GROUP_SIZE);
    assert_eq!(store.verified_ranges(id)?, verified);
    assert_eq!(fetch_missing(store, id, &update.new)?, 3 * GROUP_SIZE);
    update.is_whole(store)
}

#[test]
fn impossible_reserve_fails_before_file_creation() -> Result<()> {
    let dir = test_path("fail");
    fs::create_dir_all(&dir)?;
    let store = PackStore::open(&dir)?.with_free_space_reserve(u64::MAX);
    let id = ObjectId::from(blake3::hash(b"x"));
    assert!(store.create(id, 1).is_err());
    assert!(fs::read_dir(&dir)?.next().is_none());
    fs::remove_dir_all(dir)?;
    Ok(())
}

/// D5: 256 MiB in 1 MiB writes hashes every byte once, plus one final
/// root check — no rereading of covered groups per write.
#[test]
fn write_256_mib_hashes_each_byte_once() -> Result<()> {
    const MIB: usize = 1024 * 1024;
    let (_dir, store) = temp_store();
    let data = (0..256 * MIB)
        .map(|index| (index as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3])
        .collect::<Vec<_>>();
    let id = ObjectId::from(blake3::hash(&data));
    store.create(id, data.len() as u64)?;
    HASHED.with(|counter| counter.set(0));
    for (index, chunk) in data.chunks(MIB).enumerate() {
        store.write_range(id, (index * MIB) as u64, chunk)?;
    }
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    let hashed = HASHED.with(|counter| counter.get());
    assert!(
        hashed <= 2 * data.len() as u64,
        "hashed {hashed} bytes for {} written",
        data.len()
    );
    Ok(())
}

/// R2.2: groups written with their parent nodes are sealed by the root
/// of the tree; the data is not hashed again.
#[test]
fn seal_with_its_tree_hashes_no_data() -> Result<()> {
    let (dir, store) = temp_store();
    let data = (0..8 * GROUP_SIZE as usize + 5)
        .map(|index| (index % 253) as u8)
        .collect::<Vec<_>>();
    let id = ObjectId::from(blake3::hash(&data));
    let tree = fs::read(tree_file(&dir.0, &data)?)?;
    let parents = tree
        .chunks_exact(64)
        .enumerate()
        .map(|(index, pair)| Ok((index as u64, pair.try_into()?)))
        .collect::<Result<Vec<(u64, [u8; 64])>>>()?;
    store.create(id, data.len() as u64)?;
    HASHED.with(|counter| counter.set(0));
    assert_eq!(
        store
            .write_bao(id, data.len() as u64, &parents, 0, &data)?
            .state,
        ObjectState::Complete
    );
    assert_eq!(HASHED.with(|counter| counter.get()), 0);
    Ok(())
}

/// D6, R2.2: while a long seal or validate holds the lock of B, reads and
/// Observe of A and the status of B (also as `BlobStatus`) do not wait.
#[test]
fn read_of_one_object_does_not_wait_for_another() -> Result<()> {
    let (_dir, store) = temp_store();
    let mut ids = Vec::new();
    for fill in [1u8, 2] {
        let data = vec![fill; GROUP_SIZE as usize * 2];
        let id = ObjectId::from(blake3::hash(&data));
        store.create(id, data.len() as u64)?;
        store.write_range(id, 0, &data)?;
        ids.push(id);
    }
    let (a, b) = (ids[0], ids[1]);
    let slot_b = store.slot(b)?;
    let range = ByteRange::new(0, GROUP_SIZE)?;
    let read_in_thread = |id: ObjectId| {
        let store = store.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(store.read_range(id, range).map(|bytes| bytes[0]));
        });
        rx.recv_timeout(Duration::from_secs(10))
    };
    let _sealing_b = lock(&slot_b.object);
    assert_eq!(read_in_thread(a).expect("A must not wait for B")?, 1);
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = store.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let _ = tx.send(runtime.block_on(async move {
            use futures_lite::StreamExt;
            let blobs = crate::PackBlobStore::new(reader.clone());
            let status = blobs.blobs().status(iroh_blobs::Hash::from(b.0)).await?;
            let mut observe = blobs
                .blobs()
                .observe(iroh_blobs::Hash::from(a.0))
                .stream()
                .await?;
            let first = observe.next().await.context("observe ended")?;
            anyhow::Ok((reader.status(b)?.size, status, first.size()))
        }));
    });
    let (size, status, observed) = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("status of B and Observe of A must not wait for B")?;
    assert_eq!(size, 2 * GROUP_SIZE);
    assert!(matches!(
        status,
        iroh_blobs::api::blobs::BlobStatus::Complete { .. }
    ));
    assert_eq!(observed, 2 * GROUP_SIZE);
    Ok(())
}

/// B11: an object whose recovery fails (here its data cannot be opened) is
/// dropped like one with an unreadable state; the store opens with the rest.
#[cfg(windows)]
#[test]
fn object_that_fails_recovery_does_not_stop_open() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, store) = temp_store();
    let good_data = vec![5u8; GROUP_SIZE as usize];
    let good = ObjectId::from(blake3::hash(&good_data));
    store.create(good, GROUP_SIZE)?;
    store.write_range(good, 0, &good_data)?;
    let bad = ObjectId::from(blake3::hash(b"cannot recover"));
    store.create(bad, 2 * GROUP_SIZE)?;
    drop(store);
    let paths = ObjectPaths::new(&dir.0, bad);
    append_wal(&paths.wal, ByteRange::new(0, GROUP_SIZE)?)?;
    let held = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&paths.part)?;
    let reopened = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    assert!(reopened.status(bad).is_err());
    assert_eq!(reopened.status(good)?.state, ObjectState::Complete);
    drop(held);
    Ok(())
}

/// B14: `remove` waits for a busy object (a seal or `validate`) without
/// the table lock, so every other object stays reachable meanwhile.
#[test]
fn remove_waits_for_the_object_without_the_table_lock() -> Result<()> {
    let (_dir, store) = temp_store();
    let a = ObjectId::from(blake3::hash(b"busy"));
    let b = ObjectId::from(blake3::hash(b"other"));
    store.create(a, GROUP_SIZE)?;
    store.create(b, GROUP_SIZE)?;
    let slot = store.slot(a)?;
    let busy = lock(&slot.object);
    let remover = {
        let store = store.clone();
        std::thread::spawn(move || store.remove(a))
    };
    std::thread::sleep(Duration::from_millis(200));
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = store.clone();
    std::thread::spawn(move || {
        let _ = tx.send((reader.status(b).is_ok(), reader.objects().len()));
    });
    let seen = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the table must not wait for a busy object");
    assert_eq!(seen, (true, 2));
    drop(busy);
    remover.join().expect("remove");
    assert!(store.status(a).is_err());
    assert_eq!(store.create(a, GROUP_SIZE)?.verified_bytes, 0);
    Ok(())
}

/// A size nobody verified does not bind the hash: an object registered with
/// a wrong size and left without a verified group gives way to a request
/// with another size, across a restart too; a writer of the dropped object
/// verifies nothing in the new one. Once the hash tree proved the size —
/// one verified group, or the whole object — another size is refused.
#[test]
fn only_a_verified_size_binds_the_hash() -> Result<()> {
    let (dir, store) = temp_store();
    let data = vec![4u8; 2 * GROUP_SIZE as usize + 9];
    let id = ObjectId::from(blake3::hash(&data));
    let (size, wrong) = (data.len() as u64, 5 * GROUP_SIZE);
    let paths = ObjectPaths::new(&dir.0, id);
    store.create(id, wrong)?;
    let waiting = store.subscribe(id)?;
    drop(store);
    let store = PackStore::open(dir.0.clone())?.with_free_space_reserve(0);
    assert_eq!(store.status(id)?.size, wrong);

    assert_eq!(store.create(id, size)?.size, size);
    assert_eq!(fs::metadata(&paths.part)?.len(), size);
    assert!(waiting.has_changed().is_err(), "the dropped object is gone");
    // A group verified under the dropped size is not written.
    let group = &data[..GROUP_SIZE as usize];
    assert!(store.write_bao(id, wrong, &[], 0, group).is_err());
    assert_eq!(store.status(id)?.verified_bytes, 0);

    // One verified group: the size is proven and stays.
    store.write_bao(id, size, &[], 0, group)?;
    let refused = store.create(id, wrong).unwrap_err();
    assert!(refused.to_string().contains("different shape"), "{refused}");
    assert_eq!(store.status(id)?.size, size);
    assert_eq!(store.status(id)?.verified_bytes, GROUP_SIZE);
    store.write_range(id, GROUP_SIZE, &data[GROUP_SIZE as usize..])?;
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    assert!(store.create(id, wrong).is_err());
    assert_eq!(store.read_range(id, ByteRange::new(0, size)?)?, data);
    Ok(())
}

/// A writer that took the object before `remove` writes nothing after it:
/// the files under these names may belong to a new object by then.
#[test]
fn a_removed_object_takes_no_write() -> Result<()> {
    let (dir, store) = temp_store();
    let data = vec![6u8; 2 * GROUP_SIZE as usize];
    let id = ObjectId::from(blake3::hash(&data));
    store.create(id, data.len() as u64)?;
    let slot = store.slot(id)?;
    store.remove(id);
    store.create(id, 3 * GROUP_SIZE)?;
    assert!(!lock(&slot.object).is_current(data.len() as u64));
    assert_eq!(
        fs::metadata(ObjectPaths::new(&dir.0, id).part)?.len(),
        3 * GROUP_SIZE
    );
    Ok(())
}

/// `adopt`: a data file in `staging` enters a store that is open. The store
/// hashes it once and builds its own tree; a partial object of the same id
/// gives way and its writer writes no more; the object is whole after a
/// reopen; a complete object is adopted again without a file; and a layout
/// in `staging` sees what the store holds sealed.
#[test]
fn adopt_takes_a_staged_file_into_an_open_store() -> Result<()> {
    let (dir, store) = temp_store();
    let data = (0..5 * GROUP_SIZE as usize + 9)
        .map(|index| (index % 239) as u8)
        .collect::<Vec<_>>();
    let (id, size) = (ObjectId::from(blake3::hash(&data)), data.len() as u64);
    let staging = dir.0.join(STAGING_DIR);
    fs::create_dir_all(&staging)?;
    let staged = ObjectPaths::new(&staging, id);
    let layout = PackStore::open(&staging)?.with_free_space_reserve(0);
    assert!(!layout.laid_out_for_holds(id, size));
    assert_eq!(store.adopt(id, size), Err(Refusal::Missing));

    // A download of the object began: one group is there.
    store.create(id, size)?;
    store.write_range(id, 0, &data[..GROUP_SIZE as usize])?;
    let downloading = store.slot(id)?;
    fs::write(&staged.pack, &data)?;
    // A tree that is not the tree of the data: the store does not read it.
    fs::write(&staged.obao, b"not a tree")?;
    HASHED.with(|counter| counter.set(0));
    assert_eq!(store.adopt(id, size), Ok(()));
    assert_eq!(HASHED.with(|counter| counter.get()), size, "hashed once");
    assert!(lock(&downloading.object).discarded);
    assert_eq!(store.status(id)?.state, ObjectState::Complete);
    assert_eq!(store.read_range(id, ByteRange::new(0, size)?)?, data);
    assert!(store.validate(id)?.corrupt_ranges.is_empty());
    assert!(fs::read_dir(&staging)?.next().is_none(), "nothing is left");
    assert!(layout.laid_out_for_holds(id, size));
    assert!(!layout.laid_out_for_holds(id, size + 1));
    assert!(!store.laid_out_for_holds(id, size), "not a layout");

    assert_eq!(store.adopt(id, size), Ok(()));
    assert_eq!(store.adopt(id, size + 1), Err(Refusal::WrongSize));
    drop(store);
    let reopened = PackStore::open(&dir.0)?;
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    assert_eq!(reopened.read_range(id, ByteRange::new(0, size)?)?, data);
    Ok(())
}

/// Pure-Raw installed packs backed by `.slices` serve Bao-verified ranges,
/// validate cleanly, reload across restarts, and supply bytes to `import_partial`
/// without keeping a duplicate `.pack` file on disk.
#[test]
fn slices_backed_installed_pack_serves_validates_and_seeds_delta_updates() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("downloads");
    let lib_packs = dir.path().join("packs");
    let game_files = dir.path().join("common").join("Game").join("files");
    fs::create_dir_all(&lib_packs)?;
    fs::create_dir_all(&game_files)?;

    // Two game files whose concatenation equals one 2-group raw pack.
    let part_a = vec![0x3Au8; GROUP_SIZE as usize + 500];
    let part_b = vec![0xC5u8; GROUP_SIZE as usize - 100];
    fs::write(game_files.join("a.bin"), &part_a)?;
    fs::write(game_files.join("b.bin"), &part_b)?;
    let mut full = part_a.clone();
    full.extend_from_slice(&part_b);
    let (id, size) = (ObjectId::from(blake3::hash(&full)), full.len() as u64);

    let store = PackStore::open_with_library(&cache, Some(lib_packs.clone()))?
        .with_free_space_reserve(0);
    store.create(id, size)?;
    store.write_range(id, 0, &full)?;
    // Handoff moves `.pack` to library, then compaction writes `.slices` and deletes `.pack`.
    let pack_in_lib = sealed_object_path(&lib_packs, id);
    fs::rename(sealed_object_path(&cache, id), &pack_in_lib)?;
    assert!(store.commit_install(id)?);

    let map = dodged_package::PackSlices {
        base: game_files.clone(),
        slices: vec![
            dodged_package::PackSlice {
                path: "a.bin".into(),
                offset: 0,
                len: part_a.len() as u64,
            },
            dodged_package::PackSlice {
                path: "b.bin".into(),
                offset: 0,
                len: part_b.len() as u64,
            },
        ],
    };
    fs::write(slices_object_path(&lib_packs, id), serde_json::to_vec(&map)?)?;
    assert!(store.commit_install(id)?);
    fs::remove_file(&pack_in_lib)?;
    assert!(!pack_in_lib.exists());

    // Serving, reading across slice boundaries, and Bao validation all read from game files.
    assert_eq!(store.read_range(id, ByteRange::new(0, size)?)?, full);
    assert_eq!(
        store.read_range(id, ByteRange::new(GROUP_SIZE, GROUP_SIZE + 800)?)?,
        &full[GROUP_SIZE as usize..GROUP_SIZE as usize + 800]
    );
    let report = store.validate(id)?;
    assert!(report.corrupt_ranges.is_empty());
    assert!(report.missing_ranges.is_empty());
    assert_eq!(
        report.valid_ranges.iter().map(|r| r.len()).sum::<u64>(),
        size
    );

    // Bao `ReadBytesAt` works directly on `open_bao`.
    let (data_reader, _obao) = store.open_bao(id)?;
    let slice_bytes = bao_tree::io::mixed::ReadBytesAt::read_bytes_at(
        &data_reader,
        GROUP_SIZE,
        800,
    )?;
    assert_eq!(
        &slice_bytes[..],
        &full[GROUP_SIZE as usize..GROUP_SIZE as usize + 800]
    );

    // Delta update (`import_partial`) copies unchanged bytes straight from `.slices`.
    let mut v2 = full.clone();
    v2[GROUP_SIZE as usize + 600] ^= 0xFF;
    let v2_id = ObjectId::from(blake3::hash(&v2));
    let v2_obao_dir = dir.path().join("v2-src");
    let v2_src = PackStore::open(&v2_obao_dir)?.with_free_space_reserve(0);
    v2_src.create(v2_id, size)?;
    v2_src.write_range(v2_id, 0, &v2)?;
    let imported = store.import_partial(
        v2_id,
        size,
        &[BasePiece {
            pack: id.0,
            from: 0,
            to: 0,
            len: GROUP_SIZE,
        }],
        &ObjectPaths::new(&v2_obao_dir, v2_id).obao,
    )?;
    assert_eq!(imported.verified_bytes, GROUP_SIZE);

    // Reloading the store after restart preserves `.slices`-backed object.
    drop(store);
    let reopened = PackStore::open_with_library(&cache, Some(lib_packs))?
        .with_free_space_reserve(0);
    assert_eq!(reopened.status(id)?.state, ObjectState::Complete);
    assert_eq!(reopened.read_range(id, ByteRange::new(0, size)?)?, full);
    Ok(())
}

/// Regression: `open_roots_with_common` confines `.slices` targets to `common/`,
/// and `validate` / `has_complete_data` evict stale `installed` slots whose
/// backing files vanished so retries never deadlock on a ghost Complete entry.
#[test]
fn slices_confinement_and_stale_installed_eviction() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("downloads");
    let lib_packs = dir.path().join("packs");
    let common = dir.path().join("common");
    let game_files = common.join("Game").join("files");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&lib_packs)?;
    fs::create_dir_all(&game_files)?;
    fs::create_dir_all(&outside)?;

    let data = vec![0x5Au8; GROUP_SIZE as usize + 123];
    let (id, size) = (ObjectId::from(blake3::hash(&data)), data.len() as u64);
    fs::write(game_files.join("a.bin"), &data)?;
    fs::write(outside.join("a.bin"), &data)?;

    let store = PackStore::open_roots_with_common(
        vec![(cache.clone(), Some(lib_packs.clone()))],
        vec![common.clone()],
    )?
    .with_free_space_reserve(0);
    store.create(id, size)?;
    store.write_range(id, 0, &data)?;

    // `.slices` pointing outside `common/` is rejected by `commit_install`.
    fs::write(
        slices_object_path(&lib_packs, id),
        serde_json::to_vec(&dodged_package::PackSlices {
            base: outside,
            slices: vec![dodged_package::PackSlice {
                path: "a.bin".into(),
                offset: 0,
                len: size,
            }],
        })?,
    )?;
    assert!(store.commit_install(id).is_err());

    // Valid `.slices` inside `common/` commits cleanly.
    fs::write(
        slices_object_path(&lib_packs, id),
        serde_json::to_vec(&dodged_package::PackSlices {
            base: game_files.clone(),
            slices: vec![dodged_package::PackSlice {
                path: "a.bin".into(),
                offset: 0,
                len: size,
            }],
        })?,
    )?;
    assert!(store.commit_install(id)?);
    assert!(store.has_complete_data(id, |s| s == size));

    // Delete the game file out from under `.slices`: `has_complete_data` and `validate`
    // must both evict the stale slot instead of leaving an un-redownloadable Complete entry.
    fs::remove_file(game_files.join("a.bin"))?;
    assert!(!store.has_complete_data(id, |s| s == size));
    assert!(store.status(id).is_err());

    // Re-create & re-commit, then test `validate` eviction path directly.
    fs::write(game_files.join("a.bin"), &data)?;
    store.create(id, size)?;
    store.write_range(id, 0, &data)?;
    assert!(store.commit_install(id)?);
    fs::remove_file(game_files.join("a.bin"))?;
    assert!(store.validate(id).is_err());
    assert!(store.status(id).is_err());
    Ok(())
}

/// Sparse `.part` creation lets a far group write land immediately without
/// zero-filling the hole, and `object_bytes_on_disk` tracks allocated space
/// rather than overcounting sparse logical size.
#[test]
fn sparse_part_allows_fast_far_write_and_tracks_allocated_space() -> Result<()> {
    const SIZE: u64 = 32 * 1024 * 1024;
    let (dir, store) = temp_store();
    let id = ObjectId::from(blake3::hash(b"sparse-part-test"));
    store.create(id, SIZE)?;
    let before = object_bytes_on_disk(&dir.0, id);
    let tail = vec![0x42u8; GROUP_SIZE as usize];
    store.write_range(id, SIZE - GROUP_SIZE, &tail)?;
    assert_eq!(
        store.read_range(id, ByteRange::new(SIZE - GROUP_SIZE, SIZE)?)?,
        tail
    );
    let after = object_bytes_on_disk(&dir.0, id);
    #[cfg(windows)]
    {
        // On NTFS sparse files, initial allocation is near zero and writing
        // only the last 16 KiB allocates far less than the 32 MiB logical size.
        assert!(before < SIZE / 2, "expected sparse initial allocation, got {before}");
        assert!(after < SIZE / 2, "expected sparse far-write allocation, got {after}");
    }
    let _ = (before, after);
    // Remaining unverified bytes of active partials count against free space.
    assert!(store.reserved_partial_bytes(&dir.0) >= SIZE - GROUP_SIZE);
    store.remove(id);
    assert_eq!(store.reserved_partial_bytes(&dir.0), 0);
    Ok(())
}
