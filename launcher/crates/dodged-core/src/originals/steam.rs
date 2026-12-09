//! Discovery of installed originals through Steam metadata: library folders
//! and app manifests only name candidate folders. A candidate authorizes
//! nothing; `validate_source` checks its declared sizes and hashes.

use anyhow::{ensure, Context, Result};
use dodged_package::{validate_relative_path, AssetSource, Product};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use super::keyvalues::{object, read_metadata, text_value, KvValue};
use super::{resolve_source_root, windows_name_key, SourceCandidate};

const MAX_STEAM_ROOTS: usize = 16;
const MAX_LIBRARIES: usize = 128;

/// Discover all current Steam-library candidates, without launching Steam or
/// altering registry, original directories, file attributes, or permissions.
pub fn discover_source(source: &AssetSource) -> Result<Vec<SourceCandidate>> {
    discover_source_in(source, &steam_roots())
}

/// Deterministic discovery entry point; callers may provide known Steam roots.
/// Bad/stale metadata in one library never hides a valid later candidate.
pub fn discover_source_in(
    source: &AssetSource,
    steam_roots: &[PathBuf],
) -> Result<Vec<SourceCandidate>> {
    source.validate()?;
    ensure!(steam_roots.len() <= MAX_STEAM_ROOTS, "too many Steam roots");
    let mut libraries = Vec::new();
    let mut seen = HashSet::new();
    for root in steam_roots {
        let Ok(root) = resolve_source_root(root) else {
            continue;
        };
        add_library(&root, &mut libraries, &mut seen);
        let Ok(metadata) = read_metadata(&root.join("steamapps/libraryfolders.vdf")) else {
            continue;
        };
        let Some(folders) = object(&metadata, "libraryfolders") else {
            continue;
        };
        for (index, value) in folders {
            if index.parse::<u32>().is_err() {
                continue;
            }
            let path = match value {
                KvValue::Text(path) => Some(path.as_str()),
                KvValue::Object(folder) => text_value(folder, "path"),
            };
            if let Some(path) = path {
                add_library(Path::new(path), &mut libraries, &mut seen);
            }
        }
    }
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for library in libraries {
        let candidate = match &source.product {
            Product::Steam { .. } => steam_candidate(&library, source.install_app_id()),
            Product::SteamWorkshop { app_id, item_id } => {
                let root = library
                    .join("steamapps/workshop/content")
                    .join(app_id.to_string())
                    .join(item_id);
                resolve_source_root(&root).map(|root| SourceCandidate {
                    root,
                    build_id: None,
                })
            }
        };
        if let Ok(candidate) = candidate {
            if seen.insert(windows_name_key(&candidate.root)) {
                candidates.push(candidate);
            }
        }
    }
    Ok(candidates)
}

fn add_library(path: &Path, libraries: &mut Vec<PathBuf>, seen: &mut HashSet<String>) {
    if libraries.len() >= MAX_LIBRARIES {
        return;
    }
    if let Ok(root) = resolve_source_root(path) {
        if seen.insert(windows_name_key(&root)) {
            libraries.push(root);
        }
    }
}

fn steam_candidate(library: &Path, app_id: u32) -> Result<SourceCandidate> {
    let manifest = read_metadata(&library.join(format!("steamapps/appmanifest_{app_id}.acf")))?;
    let state = object(&manifest, "AppState").context("missing Steam AppState")?;
    let declared = text_value(state, "appid").context("missing Steam AppID")?;
    ensure!(declared == app_id.to_string(), "wrong Steam AppID");
    let install_dir = text_value(state, "installdir").context("missing Steam install directory")?;
    validate_relative_path(install_dir).context("invalid Steam install directory")?;
    let root = resolve_source_root(&library.join("steamapps/common").join(install_dir))?;
    let build_id = text_value(state, "buildid")
        .filter(|id| !id.is_empty() && id.len() <= 32 && id.bytes().all(|c| c.is_ascii_digit()))
        .map(str::to_owned);
    Ok(SourceCandidate { root, build_id })
}

fn steam_roots() -> Vec<PathBuf> {
    use std::{os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::System::Registry::*;
    let entries = [
        (HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath"),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Valve\\Steam", "InstallPath"),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\WOW6432Node\\Valve\\Steam",
            "InstallPath",
        ),
    ];
    let mut roots = Vec::new();
    for (hive, key, value) in entries {
        let key: Vec<_> = key.encode_utf16().chain(Some(0)).collect();
        let value: Vec<_> = value.encode_utf16().chain(Some(0)).collect();
        let mut buffer = [0u16; 4096];
        let mut bytes = (buffer.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                hive,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status == 0
            && bytes >= 2
            && bytes as usize <= buffer.len() * 2
            && bytes.is_multiple_of(2)
        {
            let length = bytes as usize / 2;
            if let Some(end) = buffer[..length].iter().position(|value| *value == 0) {
                roots.push(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..end])));
            }
        }
    }
    roots
}
