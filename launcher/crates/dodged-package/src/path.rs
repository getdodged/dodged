//! Paths inside a package (§4): the same rule on every OS, and the key that
//! finds two paths a case-insensitive file system would merge.
use crate::{
    empty_hash, unicode, validate_object, Hash, ObjectRef, PackageFile, MAX_FILES, MAX_PATH_BYTES,
};
use anyhow::{bail, ensure, Result};
use dodged_sdk_proto::text::is_hidden;
use std::collections::{HashMap, HashSet};

/// `/` separates non-empty components other than `.` and `..`; a component
/// has at most 255 UTF-16 units and no dot or space at its end; no hidden
/// character (§1.5) and none of `\ : < > " | ? *`; no Windows device name.
/// The installer still resolves and pins the files below its own root.
pub fn validate_relative_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty() && path.len() <= MAX_PATH_BYTES,
        "path must be 1..={MAX_PATH_BYTES} bytes of UTF-8: {path:?}"
    );
    if let Some(c) = path
        .chars()
        .find(|&c| is_hidden(c) || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        bail!(
            "path has a forbidden character U+{:04X}: {path:?}",
            c as u32
        );
    }
    for part in path.split('/') {
        ensure!(
            !part.is_empty() && part != "." && part != "..",
            "path has an empty, . or .. component: {path:?}"
        );
        ensure!(
            !part.ends_with(['.', ' ']),
            "path component ends with a dot or a space: {path:?}"
        );
        ensure!(
            part.encode_utf16().count() <= 255,
            "path component is longer than 255 UTF-16 units: {path:?}"
        );
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ');
        ensure!(!reserved_name(stem), "reserved Windows name: {path:?}");
    }
    Ok(())
}

/// A path no tree of sources holds (§4): a component `.git` or `.dodged`,
/// or their 8.3 names `git~N` and `dodged~N`, at any depth — the folder's
/// git and the launcher's own folder. Without regard to ASCII case, after
/// trailing dots and spaces.
pub fn is_service_path(path: &str) -> bool {
    path.split('/').any(|part| {
        let part = part.trim_end_matches(['.', ' ']).to_ascii_lowercase();
        let short = |stem: &str| {
            (part
                .strip_prefix(stem)
                .and_then(|rest| rest.strip_prefix('~')))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        part == ".git" || part == ".dodged" || short("git") || short("dodged")
    })
}

/// A tree of sources (§4): a `content.json` in the old form, checked by its
/// rules, with no [`is_service_path`].
pub fn source_tree(bytes: &[u8]) -> Result<crate::Content> {
    let tree = crate::Content::decode(bytes)?;
    if let Some(file) = (tree.files.iter()).find(|file| is_service_path(&file.path)) {
        bail!("a source path holds .git or .dodged: {:?}", file.path);
    }
    Ok(tree)
}

/// The entry points for AI agents the launcher writes at the top of a folder
/// of sources. A rule of the launcher, not of §4: it never packs them and
/// saves no sources that hold them.
pub const AGENT_ENTRY_POINTS: [&str; 2] = ["CLAUDE.local.md", "AGENTS.override.md"];

/// Not of the sources in a folder of sources: what [`is_service_path`]
/// names, or one of [`AGENT_ENTRY_POINTS`] at the top.
pub fn outside_sources(path: &str) -> bool {
    let top = path.trim_end_matches(['.', ' ']);
    is_service_path(path)
        || AGENT_ENTRY_POINTS
            .iter()
            .any(|name| top.eq_ignore_ascii_case(name))
}

/// Device names; the stem is compared without regard to ASCII case.
pub fn is_reserved_windows_name(stem: &str) -> bool {
    reserved_name(stem)
}

fn reserved_name(stem: &str) -> bool {
    let named = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name));
    let numbered = ["COM", "LPT"].iter().any(|prefix| {
        stem.get(..3)
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && matches!(
                &stem[3..],
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
    });
    named || numbered
}

/// The path key (§4): NFC, then simple case folding of Unicode 15.1.
pub fn path_key(path: &str) -> String {
    if path.is_ascii() {
        return path.to_ascii_lowercase();
    }
    unicode::nfc(path).chars().map(unicode::fold).collect()
}

/// A list of files: valid paths and objects, one size per hash, no two paths
/// with one key and no file whose key is also a directory's.
pub fn validate_files(files: &[PackageFile]) -> Result<()> {
    check_files(files, true)
}

/// `bounded`: no file is bigger than an object may be. Only a content in
/// blocks lists files of any size.
pub(crate) fn check_files(files: &[PackageFile], bounded: bool) -> Result<()> {
    ensure!(files.len() <= MAX_FILES, "more than {MAX_FILES} files");
    let mut keys = HashSet::with_capacity(files.len());
    let mut directories = HashSet::new();
    let mut sizes: HashMap<Hash, u64> = HashMap::with_capacity(files.len());
    for file in files {
        validate_relative_path(&file.path)?;
        if bounded {
            validate_object(&ObjectRef::from(file), true)?;
        } else {
            ensure!(
                (file.size == 0) == (file.blake3 == empty_hash()),
                "the empty hash is the hash of an empty file only"
            );
        }
        let key = path_key(&file.path);
        for (index, _) in key.match_indices('/') {
            directories.insert(key[..index].to_owned());
        }
        ensure!(keys.insert(key), "two paths with one key: {:?}", file.path);
        if let Some(size) = sizes.insert(file.blake3, file.size) {
            ensure!(size == file.size, "one hash has conflicting sizes");
        }
    }
    if let Some(key) = keys.intersection(&directories).next() {
        bail!("a file and a directory with one key: {key:?}");
    }
    Ok(())
}
