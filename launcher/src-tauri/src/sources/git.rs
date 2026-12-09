//! A saved folder of sources is a plain git repository
//! (docs/source-changes-design.md §2): `git log`, `git diff`, editors and AI
//! agents work in it at once. Only written: the launcher never runs git and
//! never reads `.git`, but for whether it is there and its own ref.
//!
//! - «Скачать в папку…» into a folder without `.git`: the release as the
//!   commit of `main` and of `dodged/main`, with the index, the config and
//!   the excludes, made in `.dodged/` and renamed into `.git` at once.
//! - «Подтянуть релиз»: only when `.git` holds `refs/remotes/dodged/main`,
//!   the new release as its child on that ref; `HEAD`, the branches, the
//!   index and the files of the person stay as they are.
//!
//! One release has the same tree, author, message, time and trailer
//! everywhere: `DODGED <dodged@invalid>`, the message `Релиз №N` at its
//! `activationAt` with the tag `release-N` when a proven read of the record
//! named the release current ([`Named`]), else `Релиз <hash8>` at time 0;
//! the trailer `Dodged-Release`. Its parent, and so the SHA of the commit,
//! depends on the release the folder was started from.

use super::folder::{self, Side};
use super::store::{Store, SERVICE};
use crate::releases::Named;
use anyhow::{ensure, Context, Result};
use dodged_net::tree;
use dodged_package::{outside_sources, Hash, ObjectRef, AGENT_ENTRY_POINTS};
use std::collections::BTreeMap;
use std::path::Path;

/// The ref of the releases.
const REMOTE: &str = "refs/remotes/dodged/main";
/// The person's branch, made once by the save.
const MAIN: &str = "refs/heads/main";
/// `.dodged/<NEW>` is renamed into `.git` once whole.
const NEW: &str = "git-new";
const CONFIG: &str = "[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = false\n\tsymlinks = false\n\tignorecase = true\n\tautocrlf = false\n";
/// Files as they are: no line endings changed, and no filter, `ident` or
/// encoding a `.gitattributes` of the sources names (`filter=lfs` with an
/// `.lfsconfig` of the publisher would send git to his server): this file
/// comes before the tree's own (22.11).
const ATTRIBUTES: &str = "* -text -filter -ident -working-tree-encoding\n";

/// An object of the release bigger than this gets no `.git`: it is read
/// whole, and a commit is no reason to run out of memory.
const LARGEST: u64 = 128 * 1024 * 1024;

/// SHA-1 of a git object.
type Sha = [u8; 20];

/// After «Скачать в папку…» into `folder`: a failure is only written down,
/// and the half-made `.git` removed.
pub fn saved(store: &Store, folder: &Path, side: Side, known: &Named) {
    if let Err(error) = create(store, folder, side, known) {
        let _ = std::fs::remove_dir_all(folder.join(SERVICE).join(NEW));
        eprintln!("sources .git not written: {error:#}");
    }
}

/// After «Подтянуть релиз» into `folder`: a failure is only written down.
pub fn pulled(store: &Store, folder: &Path, side: Side, known: &Named) {
    if let Err(error) = advance(store, folder, side, known) {
        eprintln!("sources .git not advanced: {error:#}");
    }
}

fn create(store: &Store, folder: &Path, side: Side, known: &Named) -> Result<()> {
    if folder.join(".git").exists() {
        return Ok(());
    }
    // `.dodged` and `.dodged/<NEW>` plain folders: [`put`] checks below them.
    folder::ensure_clear(folder, &format!("{SERVICE}/{NEW}/HEAD"))?;
    let new = folder.join(SERVICE).join(NEW);
    match std::fs::remove_dir_all(&new) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    std::fs::create_dir_all(&new)?;
    let number = known.get(&hex::encode(side.root)).copied();
    let files = blobs(store, side, &new)?;
    let commit = commit(&new, &files, None, &side.root, number)?;
    let line = format!("{}\n", hex::encode(commit));
    put(&new, MAIN, line.as_bytes())?;
    put(&new, REMOTE, line.as_bytes())?;
    std::fs::create_dir_all(new.join("refs/tags"))?;
    tag(&new, &commit, number)?;
    put(&new, "HEAD", b"ref: refs/heads/main\n")?;
    put(&new, "config", CONFIG.as_bytes())?;
    // The launcher's folder and the entry points of AI agents it writes.
    let exclude: String = std::iter::once(format!("{SERVICE}/\n"))
        .chain(AGENT_ENTRY_POINTS.iter().map(|name| format!("/{name}\n")))
        .collect();
    put(&new, "info/exclude", exclude.as_bytes())?;
    put(&new, "info/attributes", ATTRIBUTES.as_bytes())?;
    put(&new, "index", &index(&files))?;
    std::fs::rename(&new, folder.join(".git"))?;
    Ok(())
}

fn advance(store: &Store, folder: &Path, side: Side, known: &Named) -> Result<()> {
    let git = folder.join(".git");
    let Some(parent) = own_ref(&git) else {
        return Ok(());
    };
    folder::ensure_clear(folder, ".git/HEAD")?;
    let number = known.get(&hex::encode(side.root)).copied();
    let files = blobs(store, side, &git)?;
    let commit = commit(&git, &files, Some(&parent), &side.root, number)?;
    put(
        &git,
        REMOTE,
        format!("{}\n", hex::encode(commit)).as_bytes(),
    )?;
    tag(&git, &commit, number)
}

/// `refs/tags/release-N` at `commit` when the number is known and no such
/// loose tag is there yet.
fn tag(git: &Path, commit: &Sha, number: Option<(u32, u32)>) -> Result<()> {
    let Some((id, _)) = number else {
        return Ok(());
    };
    let path = format!("refs/tags/release-{id}");
    if git.join(&path).exists() {
        return Ok(());
    }
    put(git, &path, format!("{}\n", hex::encode(commit)).as_bytes())
}

/// The commit `refs/remotes/dodged/main` names, loose or in `packed-refs`.
fn own_ref(git: &Path) -> Option<String> {
    let loose = std::fs::read_to_string(git.join(REMOTE)).ok();
    let packed = || {
        let refs = std::fs::read_to_string(git.join("packed-refs")).ok()?;
        let suffix = format!(" {REMOTE}");
        (refs.lines()).find_map(|line| line.strip_suffix(&suffix).map(str::to_owned))
    };
    let sha = loose.map(|s| s.trim().to_owned()).or_else(packed)?;
    (sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha)
}

/// Every file of `side` as a blob of `git`, from its object checked against
/// its BLAKE3; the paths sorted.
fn blobs(store: &Store, side: Side, git: &Path) -> Result<Vec<(String, Sha)>> {
    let listing = side.source;
    let wanted: Vec<usize> = (0..listing.files.len())
        .filter(|&i| {
            let path = &listing.files[i].path;
            !outside_sources(path) && !folder::shell_file(path)
        })
        .collect();
    folder::fetch(store, side, &wanted)?;
    let packed = tree::packed(listing)?;
    let mut by_object: BTreeMap<Hash, (ObjectRef, Vec<(usize, u64)>)> = BTreeMap::new();
    let mut out = Vec::new();
    for index in wanted {
        match tree::holder(listing, &packed, index) {
            Some((object, at)) => (by_object.entry(object.blake3))
                .or_insert((object, Vec::new()))
                .1
                .push((index, at)),
            None => out.push((listing.files[index].path.clone(), object(git, "blob", b"")?)),
        }
    }
    for (holder, files) in by_object.into_values() {
        ensure!(
            holder.size <= LARGEST,
            "объект релиза больше {LARGEST} байт"
        );
        let bytes = store.read_object(&holder)?;
        for (index, at) in files {
            let file = &listing.files[index];
            let bytes = (usize::try_from(at).ok())
                .and_then(|at| bytes.get(at..at.checked_add(usize::try_from(file.size).ok()?)?))
                .context("файл вне своего объекта")?;
            ensure!(
                blake3::hash(bytes).as_bytes() == &file.blake3,
                "файл {} не совпал с BLAKE3 списка исходников",
                file.path
            );
            out.push((file.path.clone(), object(git, "blob", bytes)?));
        }
    }
    out.sort();
    Ok(out)
}

/// The tree of `files` and the commit of release `root` upon `parent`;
/// `number` — its `releaseId` and `activationAt`, when known.
fn commit(
    git: &Path,
    files: &[(String, Sha)],
    parent: Option<&str>,
    root: &Hash,
    number: Option<(u32, u32)>,
) -> Result<Sha> {
    let files: Vec<(&str, Sha)> = files.iter().map(|(p, s)| (p.as_str(), *s)).collect();
    let tree = tree_of(git, &files)?;
    let release = hex::encode(root);
    let mut body = format!("tree {}\n", hex::encode(tree));
    if let Some(parent) = parent {
        body += &format!("parent {parent}\n");
    }
    let (title, time) = match number {
        Some((id, at)) => (format!("Релиз №{id}"), at),
        None => (format!("Релиз {}", &release[..8]), 0),
    };
    let who = format!("DODGED <dodged@invalid> {time} +0000");
    body += &format!("author {who}\ncommitter {who}\n\n{title}\n\nDodged-Release: {release}\n");
    object(git, "commit", body.as_bytes())
}

/// The tree of `files` (paths under it): entries in git's order, a folder
/// compared as its name with `/`.
fn tree_of(git: &Path, files: &[(&str, Sha)]) -> Result<Sha> {
    let mut folders: BTreeMap<&str, Vec<(&str, Sha)>> = BTreeMap::new();
    let mut entries = Vec::new();
    for &(path, sha) in files {
        match path.split_once('/') {
            Some((name, rest)) => folders.entry(name).or_default().push((rest, sha)),
            None => entries.push((path.to_owned(), "100644", path, sha)),
        }
    }
    for (name, inner) in folders {
        entries.push((format!("{name}/"), "40000", name, tree_of(git, &inner)?));
    }
    entries.sort();
    let mut body = Vec::new();
    for (_, mode, name, sha) in entries {
        body.extend_from_slice(format!("{mode} {name}\0").as_bytes());
        body.extend_from_slice(&sha);
    }
    object(git, "tree", &body)
}

/// `.git/index` version 2 of `files` (sorted): stat fields zero — git hashes
/// the files again and finds them clean.
fn index(files: &[(String, Sha)]) -> Vec<u8> {
    let mut out = b"DIRC".to_vec();
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&(files.len() as u32).to_be_bytes());
    for (path, sha) in files {
        let start = out.len();
        out.extend_from_slice(&[0; 24]); // ctime, mtime, dev, ino
        out.extend_from_slice(&0o100644u32.to_be_bytes());
        out.extend_from_slice(&[0; 12]); // uid, gid, size
        out.extend_from_slice(sha);
        out.extend_from_slice(&(path.len().min(0xFFF) as u16).to_be_bytes());
        out.extend_from_slice(path.as_bytes());
        let padding = 8 - (out.len() - start) % 8;
        out.resize(out.len() + padding, 0);
    }
    let digest = sha1_smol::Sha1::from(&out).digest().bytes();
    out.extend_from_slice(&digest);
    out
}

/// Loose object `kind` of `body` in `git`: its SHA-1.
fn object(git: &Path, kind: &str, body: &[u8]) -> Result<Sha> {
    let header = format!("{kind} {}\0", body.len());
    let mut hasher = sha1_smol::Sha1::new();
    hasher.update(header.as_bytes());
    hasher.update(body);
    let sha = hasher.digest().bytes();
    let name = hex::encode(sha);
    let path = format!("objects/{}/{}", &name[..2], &name[2..]);
    if !tree::join(git, &path).exists() {
        let mut raw = Vec::with_capacity(header.len() + body.len());
        raw.extend_from_slice(header.as_bytes());
        raw.extend_from_slice(body);
        put(
            git,
            &path,
            &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1),
        )?;
    }
    Ok(sha)
}

/// `bytes` into `path` of `git` ([`folder::clear`] on the way), through
/// `<path>.lock` renamed into place; a lock already there is git's own, and
/// the write fails.
fn put(git: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    folder::ensure_clear(git, path)?;
    let path = tree::join(git, path);
    std::fs::create_dir_all(path.parent().context("папка файла")?)?;
    let lock = path.with_extension("lock");
    let mut file = (std::fs::OpenOptions::new().write(true).create_new(true))
        .open(&lock)
        .with_context(|| format!("{} занят", lock.display()))?;
    let written = file.write_all(bytes).and_then(|()| {
        drop(file);
        std::fs::rename(&lock, path)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&lock);
    }
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::store::unrecorded;
    use dodged_package::Content;
    use std::process::Command;

    #[test]
    fn objects_have_the_shas_of_git() -> Result<()> {
        let git = tempfile::tempdir()?;
        let hello = object(git.path(), "blob", b"hello\n")?;
        assert_eq!(
            hex::encode(hello),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        let empty = tree_of(git.path(), &[])?;
        assert_eq!(
            hex::encode(empty),
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
        let raw = std::fs::read(
            git.path()
                .join("objects/ce/013625030ba8dba906f756967f9e9ca394464a"),
        )?;
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&raw).unwrap();
        assert_eq!(raw, b"blob 6\0hello\n");
        // A folder sorts as its name with `/`: `a.b` < `a/` < `a0`.
        let tree = tree_of(git.path(), &[("a.b", hello), ("a/x", hello), ("a0", hello)])?;
        assert_eq!(
            hex::encode(tree),
            "789782debc5f8a6357d255c85ef58af981aa5a9e",
            "as `git mktree` makes it"
        );
        Ok(())
    }

    /// Release `files` sealed in `objects`: whole files, the first two in
    /// one pack, an empty one in none.
    fn release(objects: &Path, files: &[(&str, &[u8])]) -> Content {
        let seal = |bytes: &[u8]| {
            let hash = *blake3::hash(bytes).as_bytes();
            let path = tree::object_path(objects, &hash);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
            hex::encode(hash)
        };
        let pack = [files[0].1, files[1].1].concat();
        let listed: Vec<String> = (files.iter().enumerate())
            .map(|(i, (path, bytes))| {
                let at = match i {
                    0 | 1 => r#","pack":0"#,
                    _ if !bytes.is_empty() => {
                        seal(bytes);
                        ""
                    }
                    _ => "",
                };
                let hash = blake3::hash(bytes).to_hex();
                format!(
                    r#"{{"path":"{path}","size":{},"blake3":"{hash}"{at}}}"#,
                    bytes.len()
                )
            })
            .collect();
        let json = format!(
            r#"{{"files":[{}],"packs":[{{"size":{},"blake3":"{}"}}]}}"#,
            listed.join(","),
            pack.len(),
            seal(&pack)
        );
        Content::decode(json.as_bytes()).unwrap()
    }

    fn git(folder: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(args)
            .output()
            .expect("для этого теста нужен git в PATH");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The save makes a repository git finds whole and clean; «Подтянуть»
    /// adds the release upon it, and `git diff dodged/main` shows the
    /// person's own change. Without git in PATH only the files are checked.
    #[test]
    fn a_saved_folder_is_a_git_repository() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (objects, work) = (dir.path().join("objects"), dir.path().join("work"));
        let fetch = |_, _, _, _| Err("нет раздающих".to_owned());
        let store = Store {
            objects: &objects,
            extra: &[],
            fetch: &fetch,
            used: &unrecorded,
            limit: None,
        };
        let one: &[(&str, &[u8])] = &[
            ("a.txt", b"one\r\n"),
            ("src/main.rs", b"fn main() {}\n"),
            ("src/b.txt", b"b\n"),
            ("empty", b""),
        ];
        let first = release(&objects, one);
        for (path, bytes) in one {
            let at = tree::join(&work, path);
            std::fs::create_dir_all(at.parent().unwrap())?;
            std::fs::write(at, bytes)?;
        }
        let dotgit = work.join(".git");
        let side = |root, source| Side { root, source };
        // The first release by its number, the second by its hash.
        let known: Named = [(hex::encode([1; 32]), (7, 1_700_000_000))].into();
        let none = Named::new();
        // `.dodged/history.txt` lies there first: the commit is the same as
        // of a folder without it, and git never sees it.
        let bare = dir.path().join("bare");
        std::fs::create_dir_all(&bare)?;
        create(&store, &bare, side([1; 32], &first), &known)?;
        std::fs::create_dir_all(work.join(SERVICE))?;
        std::fs::write(work.join(SERVICE).join("history.txt"), b"release ?\n")?;
        create(&store, &work, side([1; 32], &first), &known)?;
        assert_eq!(
            std::fs::read(dotgit.join(MAIN))?,
            std::fs::read(bare.join(".git").join(MAIN))?
        );
        assert!(!work.join(SERVICE).join(NEW).exists());
        assert_eq!(
            std::fs::read_to_string(dotgit.join("info/exclude"))?,
            ".dodged/\n/CLAUDE.local.md\n/AGENTS.override.md\n"
        );
        assert_eq!(std::fs::read_to_string(dotgit.join("config"))?, CONFIG);
        let main = std::fs::read(dotgit.join(MAIN))?;
        assert_eq!(std::fs::read(dotgit.join("refs/tags/release-7"))?, main);

        let two: &[(&str, &[u8])] = &[
            ("a.txt", b"two\r\n"),
            ("src/main.rs", b"fn main() {}\n"),
            ("src/b.txt", b"b\n"),
            ("empty", b""),
        ];
        let second = release(&objects, two);
        std::fs::write(work.join("a.txt"), b"two\r\nmine\r\n")?;
        advance(&store, &work, side([2; 32], &second), &none)?;
        assert_eq!(std::fs::read(dotgit.join(MAIN))?, main, "the branch stays");
        assert_ne!(std::fs::read(dotgit.join(REMOTE))?, main);
        // Without the own ref nothing is written.
        std::fs::remove_file(dotgit.join(REMOTE))?;
        advance(&store, &work, side([3; 32], &first), &none)?;
        assert!(!dotgit.join(REMOTE).exists());
        std::fs::write(dotgit.join(REMOTE), &main)?;

        git(&work, &["fsck", "--strict"]);
        std::fs::write(work.join("a.txt"), b"one\r\n")?;
        assert_eq!(git(&work, &["status", "--porcelain"]), "");
        let indexed = git(&work, &["ls-files"]);
        assert!(!indexed.contains(".dodged"), "{indexed}");
        let log = git(&work, &["log", "--format=%s%n%b"]);
        assert!(
            log.contains("Релиз №7") && log.contains("Dodged-Release: 0101"),
            "{log}"
        );
        // «Подтянуть» again on top, then the person's change against it.
        std::fs::write(work.join("a.txt"), b"two\r\nmine\r\n")?;
        advance(&store, &work, side([2; 32], &second), &none)?;
        git(&work, &["fsck", "--strict"]);
        let diff = git(&work, &["diff", "dodged/main"]);
        assert!(diff.contains("+mine") && !diff.contains("-two"), "{diff}");
        let log = git(&work, &["log", "--format=%s", "dodged/main"]);
        assert_eq!(log, "Релиз 02020202\nРелиз №7\n");
        let time = git(&work, &["log", "-1", "--format=%at", "release-7"]);
        assert_eq!(time, "1700000000\n");
        // A lock git holds is not overwritten.
        let lock = dotgit.join(REMOTE).with_extension("lock");
        std::fs::write(&lock, b"git")?;
        assert!(advance(&store, &work, side([3; 32], &first), &none).is_err());
        assert_eq!(std::fs::read(&lock)?, b"git");
        Ok(())
    }
}
