//! Library folders, as Steam lays them out: `<library>\common\<game folder>`
//! holds the installed games, `<library>\packs` their packs and
//! `<library>\downloads` the download cache of the games going into it, so a
//! large game needs no room on another disk. The default library is
//! `%LOCALAPPDATA%\DODGED\library` (its cache stays `cache\downloads\packs`
//! of the data folder); the user adds others in «Настройки».

use anyhow::{ensure, Result};
use std::path::{Component, Path, PathBuf, Prefix};

/// The folder of the installed games of a library.
pub const COMMON: &str = "common";
/// The folder the launcher makes when the user picks the root of a drive,
/// as Steam makes `SteamLibrary`.
pub const DRIVE_FOLDER: &str = "DODGEDLibrary";
/// Libraries the user may add.
pub use dodged_ipc::MAX_LIBRARIES;
/// Characters of a game folder name before the suffix of a collision.
const MAX_NAME_CHARS: usize = 64;

/// The library root for the folder the user picked: the folder itself, or
/// `DODGEDLibrary` in it when it is the root of a drive. Only a local disk
/// path is taken (no network share, no device path).
pub fn library_root(picked: &Path) -> Result<PathBuf> {
    let mut components = picked.components();
    ensure!(
        matches!(
            components.next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) && matches!(components.next(), Some(Component::RootDir)),
        "Папка библиотеки должна быть на локальном диске"
    );
    let mut names = 0;
    for component in components {
        match component {
            Component::Normal(name) if !name.to_string_lossy().contains(':') => names += 1,
            _ => anyhow::bail!("Папка библиотеки должна быть на локальном диске"),
        }
    }
    Ok(match names {
        0 => picked.join(DRIVE_FOLDER),
        _ => picked.to_path_buf(),
    })
}

/// Two paths name the same folder for Windows (case does not matter).
pub fn same_folder(a: &Path, b: &Path) -> bool {
    let key = |path: &Path| {
        path.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    key(a) == key(b)
}

/// `inner` is `outer` or lies inside it.
pub fn inside(inner: &Path, outer: &Path) -> bool {
    inner
        .ancestors()
        .any(|ancestor| same_folder(ancestor, outer))
}

/// The folder name of a game in `<library>\common`: its title made safe
/// for Windows — characters Windows refuses dropped, dots and spaces trimmed
/// at the end, a reserved device name prefixed with `_` — and unique: on a collision
/// with a name `taken` (case does not matter) « (№<gameId>)» is added, and a
/// number after it while that is taken too.
pub fn game_folder_name(title: &str, game_id: u64, taken: impl Fn(&str) -> bool) -> String {
    // A control character (a tab, a line break) separates words as a space.
    let cleaned: String = title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name: String = cleaned.chars().take(MAX_NAME_CHARS).collect();
    name = name.trim_end_matches(['.', ' ']).to_owned();
    if name.is_empty() {
        name = format!("Game {game_id}");
    }
    if reserved(&name) {
        name.insert(0, '_');
    }
    let taken = |name: &str| taken(&name.to_lowercase());
    if !taken(&name) {
        return name;
    }
    let with_id = format!("{name} (№{game_id})");
    if !taken(&with_id) {
        return with_id;
    }
    (2u32..)
        .map(|n| format!("{with_id} {n}"))
        .find(|candidate| !taken(candidate))
        .expect("a free name exists")
}

/// A device name Windows reserves: alone or before an extension.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    dodged_package::is_reserved_windows_name(stem)
}

/// The volume of `path` keeps access rights (NTFS, ReFS): the sandbox of the
/// network role and of the games is granted folders by their ACLs, which
/// FAT32 and exFAT do not have.
pub fn keeps_access_rights(path: &Path) -> Result<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;
    let wide = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let mut volume = vec![0u16; 1024];
    ensure!(
        unsafe { GetVolumePathNameW(wide.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) } != 0,
        "Не удалось определить диск папки: {}",
        std::io::Error::last_os_error()
    );
    let mut flags = 0u32;
    ensure!(
        unsafe {
            GetVolumeInformationW(
                volume.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                std::ptr::null_mut(),
                0,
            )
        } != 0,
        "Не удалось прочитать файловую систему диска: {}",
        std::io::Error::last_os_error()
    );
    Ok(flags & FILE_PERSISTENT_ACLS != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn free(name: &str) -> String {
        game_folder_name(name, 7, |_| false)
    }

    #[test]
    fn a_title_becomes_a_windows_safe_folder_name() {
        assert_eq!(free("Cherno: Zone 2"), "Cherno Zone 2");
        assert_eq!(free(r#"A<b>c"d/e\f|g?h*i"#), "Abcdefghi");
        assert_eq!(free("Tabs\tand\nlines"), "Tabs and lines");
        assert_eq!(free("Ends with dots... "), "Ends with dots");
        assert_eq!(free("  ..  "), "Game 7");
        assert_eq!(free("???"), "Game 7");
        assert_eq!(free("Игра «Снег»"), "Игра «Снег»");
        assert_eq!(free(&"x".repeat(200)).chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn reserved_device_names_are_avoided() {
        for name in [
            "CON", "con", "Nul", "AUX.txt", "COM1", "lpt9", "PRN . x", "COM¹",
        ] {
            let folder = free(name);
            assert!(!reserved(&folder), "{name} -> {folder}");
            assert!(folder.starts_with('_'), "{name} -> {folder}");
        }
        assert_eq!(free("CON"), "_CON");
        assert_eq!(free("Console"), "Console");
        assert_eq!(free("COM10"), "COM10");
    }

    #[test]
    fn a_collision_adds_the_game_id_then_a_number() {
        let taken = ["doom", "doom (№7)"];
        let is_taken = |name: &str| taken.contains(&name);
        assert_eq!(game_folder_name("Quake", 7, is_taken), "Quake");
        assert_eq!(game_folder_name("DOOM", 8, is_taken), "DOOM (№8)");
        assert_eq!(game_folder_name("Doom", 7, is_taken), "Doom (№7) 2");
    }

    #[test]
    fn a_drive_root_gets_its_own_library_folder() -> Result<()> {
        assert_eq!(
            library_root(Path::new(r"D:\"))?,
            PathBuf::from(r"D:\DODGEDLibrary")
        );
        assert_eq!(
            library_root(Path::new(r"D:\Games"))?,
            PathBuf::from(r"D:\Games")
        );
        assert!(library_root(Path::new(r"\\server\share\games")).is_err());
        assert!(library_root(Path::new(r"games")).is_err());
        assert!(library_root(Path::new(r"D:games")).is_err());
        assert!(inside(Path::new(r"d:\games\x"), Path::new(r"D:\Games\")));
        assert!(!inside(Path::new(r"D:\Games2"), Path::new(r"D:\Games")));
        Ok(())
    }
}
