//! A file tree of whole files (`content.json` in its old form) read from the
//! sealed objects of a PackStore: the packs and the files outside packs, each
//! under its BLAKE3. A file is read or written only with its BLAKE3 checked.
//! The launcher's updater reads the sources of its versions here, the page of
//! a game the sources of its release.

use anyhow::{ensure, Context, Result};
use dodged_package::diff::{Blob, MAX_TEXT_BYTES};
use dodged_package::{Content, Hash, ObjectRef, PackageFile};
use std::collections::BTreeMap;
use std::io::{Read as _, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

/// Where the non-empty files of a tree lie: file index → its pack and the
/// offset in it. A file outside packs is an object of its own.
pub type Packed = BTreeMap<usize, (ObjectRef, u64)>;

/// [`Packed`] of `content`. Only whole files stored as they are are read
/// here.
pub fn packed(content: &Content) -> Result<Packed> {
    let places = content.plain_files()?.into_iter().enumerate();
    Ok(places
        .filter_map(|(index, place)| {
            let (pack, offset) = place?;
            Some((index, (content.packs[pack], offset)))
        })
        .collect())
}

/// The object file `index` lies in and its offset there; none for an empty
/// file, which lies nowhere.
pub fn holder(content: &Content, packed: &Packed, index: usize) -> Option<(ObjectRef, u64)> {
    let file = &content.files[index];
    if file.size == 0 {
        return None;
    }
    Some(match packed.get(&index) {
        Some(place) => *place,
        None => (ObjectRef::from(file), 0),
    })
}

/// Where sealed object `hash` lies in the store `objects`.
pub fn object_path(objects: &Path, hash: &Hash) -> PathBuf {
    crate::sealed_object_path(objects, crate::ObjectId::from_bytes(*hash))
}

/// The verified bytes of a sealed object.
pub fn read_object(objects: &Path, object: &ObjectRef) -> Result<Vec<u8>> {
    let bytes = std::fs::read(object_path(objects, &object.blake3))?;
    ensure!(
        bytes.len() as u64 == object.size && blake3::hash(&bytes).as_bytes() == &object.blake3,
        "объект {} не прошёл проверку BLAKE3",
        blake3::Hash::from_bytes(object.blake3).to_hex()
    );
    Ok(bytes)
}

/// The sealed object that holds file `index`, opened at the file's start.
fn open_file(
    objects: &Path,
    content: &Content,
    packed: &Packed,
    index: usize,
) -> Result<std::fs::File> {
    let file = &content.files[index];
    let (object, offset) = holder(content, packed, index).context("пустой файл")?;
    let mut input = std::fs::File::open(object_path(objects, &object.blake3))
        .with_context(|| format!("файл {} ещё не получен", file.path))?;
    input.seek(SeekFrom::Start(offset))?;
    Ok(input)
}

/// File `index` of `content` from the sealed objects, checked against its
/// BLAKE3: whole when it may be read as text, else only its first bytes
/// (`dodged_package::diff::Blob`).
pub fn read_blob(objects: &Path, content: &Content, packed: &Packed, index: usize) -> Result<Blob> {
    let file = &content.files[index];
    let mut digest = blake3::Hasher::new();
    let mut bytes = Vec::new();
    if file.size > 0 {
        let mut input = open_file(objects, content, packed, index)?.take(file.size);
        if file.size <= MAX_TEXT_BYTES {
            input.read_to_end(&mut bytes)?;
            digest.update(&bytes);
        } else {
            let mut buffer = vec![0u8; 128 * 1024];
            loop {
                let n = input.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                bytes.extend(&buffer[..n.min(2usize.saturating_sub(bytes.len()))]);
                digest.update(&buffer[..n]);
            }
        }
    }
    ensure!(
        digest.finalize().as_bytes() == &file.blake3,
        "файл {} не совпал с BLAKE3 списка исходников",
        file.path
    );
    Ok(Blob {
        size: file.size,
        blake3: file.blake3,
        bytes,
    })
}

/// A relative path of `content.json` (checked by `dodged-package`: no `..`,
/// no drive, no absolute path) under `dir`.
pub fn join(dir: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(dir.to_owned(), |path, part| path.join(part))
}

/// Copies `size` bytes of `input` to a new file `output`; BLAKE3 must match.
pub fn copy_verified(
    input: &mut impl std::io::Read,
    file: &PackageFile,
    output: &Path,
) -> Result<()> {
    std::fs::create_dir_all(output.parent().context("папка файла")?)?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    let mut digest = blake3::Hasher::new();
    let mut input = input.take(file.size);
    let mut buffer = vec![0u8; 128 * 1024];
    let mut written = 0u64;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        out.write_all(&buffer[..n])?;
        written += n as u64;
    }
    ensure!(
        written == file.size && digest.finalize().as_bytes() == &file.blake3,
        "файл {} не совпал с BLAKE3 релиза",
        file.path
    );
    Ok(())
}

/// File `index` of `content`, from the sealed objects, as a new file under
/// `dest`, written with its BLAKE3 checked.
pub fn write_file(
    objects: &Path,
    content: &Content,
    packed: &Packed,
    index: usize,
    dest: &Path,
) -> Result<()> {
    let file = &content.files[index];
    let output = join(dest, &file.path);
    if file.size == 0 {
        return copy_verified(&mut std::io::empty(), file, &output);
    }
    copy_verified(
        &mut open_file(objects, content, packed, index)?,
        file,
        &output,
    )
}

/// Every file `content` lists, from the sealed objects to the folder `dest`:
/// each is a new file, written with its BLAKE3 checked.
pub fn write_files(objects: &Path, content: &Content, dest: &Path) -> Result<()> {
    let packed = packed(content)?;
    std::fs::create_dir_all(dest)?;
    for index in 0..content.files.len() {
        write_file(objects, content, &packed, index, dest)?;
    }
    Ok(())
}

/// Where a tree chosen to be saved into `chosen` goes: `chosen` itself when
/// it is empty, else a new folder `name` in it. True — the folder is new.
pub fn destination(chosen: &Path, name: &str) -> Result<(PathBuf, bool)> {
    if std::fs::read_dir(chosen)?.next().is_none() {
        return Ok((chosen.to_owned(), false));
    }
    let dest = chosen.join(name);
    ensure!(
        !dest.exists(),
        "В выбранной папке есть файлы, а папка {name} в ней уже существует: выберите пустую папку."
    );
    Ok((dest, true))
}

/// A save into [`destination`] failed: what it wrote goes — everything in
/// `dest` is its own, the folder was empty or new — and a new folder too.
pub fn undo(dest: &Path, created: bool) {
    let entries = std::fs::read_dir(dest).into_iter().flatten().flatten();
    for entry in entries {
        let path = entry.path();
        let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
    }
    if created {
        let _ = std::fs::remove_dir(dest);
    }
}
