//! Единый корень управляемых данных DODGED для основного процесса и роли.
//!
//! В релизной сборке mainnet на Windows корень — `C:\Program Files\DODGED`
//! (если каталог существует, не является ссылкой и доступен текущему
//! пользователю на запись после разового UAC-помощника установки); иначе
//! (отказ UAC, сборка testnet, тесты, не-Windows) — `<LocalAppData>/DODGED`
//! (`DODGED-testnet` для testnet). Роль получает корень явно через
//! `--dodged-net-root`.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Папка данных: `DODGED`; у сборки разработчика для testnet (фича
/// `testnet`) — своя, чтобы её данные не смешивались с данными mainnet.
const FOLDER: &str = if cfg!(feature = "testnet") {
    "DODGED-testnet"
} else {
    "DODGED"
};

/// Прежний и запасной корень в профиле пользователя: `<LocalAppData>/DODGED`
/// (у сборки для testnet — `DODGED-testnet`). Каталог не создаётся.
pub fn legacy_data_root() -> io::Result<PathBuf> {
    dirs::data_local_dir()
        .map(|base| base.join(FOLDER))
        .ok_or_else(|| io::Error::other("local application data directory is unavailable"))
}

/// Каталог `C:\Program Files\DODGED` на Windows в сборке mainnet.
#[cfg(windows)]
pub fn program_files_data_root() -> Option<PathBuf> {
    if cfg!(feature = "testnet") {
        return None;
    }
    let pf = PathBuf::from(std::env::var_os("ProgramFiles")?);
    Some(pf.join(FOLDER))
}

#[cfg(not(windows))]
pub fn program_files_data_root() -> Option<PathBuf> {
    None
}

/// Проверяет, что `dir` существует, не является ссылкой/reparse point и
/// доступен текущему процессу на запись.
pub fn is_writable_plain_dir(dir: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() || is_reparse_point(&meta) {
        return false;
    }
    let seq = PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(".dodged-root-probe-{}-{seq}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn choose_data_root(program_files: Option<PathBuf>, legacy: PathBuf) -> PathBuf {
    match program_files {
        Some(dir) if is_writable_plain_dir(&dir) => dir,
        _ => legacy,
    }
}

/// Возвращает единый корень данных DODGED: `C:\Program Files\DODGED` (если
/// каталог подготовлен и доступен на запись), иначе `<LocalAppData>/DODGED`
/// (для testnet всегда `<LocalAppData>/DODGED-testnet`). Каталог не создаётся.
pub fn managed_data_root() -> io::Result<PathBuf> {
    #[cfg(any(test, feature = "testnet"))]
    {
        legacy_data_root()
    }
    #[cfg(not(any(test, feature = "testnet")))]
    {
        static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        if let Some(root) = ROOT.get() {
            return Ok(root.clone());
        }
        let legacy = legacy_data_root()?;
        let chosen = choose_data_root(program_files_data_root(), legacy);
        Ok(ROOT.get_or_init(|| chosen).clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_writable_program_files_root_and_falls_back_to_legacy() -> io::Result<()> {
        let base = std::env::temp_dir().join(format!("dodged-data-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let pf = base.join("Program Files").join("DODGED");
        let legacy = base.join("LocalAppData").join("DODGED");
        // Missing Program Files dir falls back to legacy.
        assert_eq!(choose_data_root(Some(pf.clone()), legacy.clone()), legacy);
        // Existing writable Program Files dir wins.
        fs::create_dir_all(&pf)?;
        assert_eq!(choose_data_root(Some(pf.clone()), legacy.clone()), pf);
        // None falls back to legacy.
        assert_eq!(choose_data_root(None, legacy.clone()), legacy);
        let _ = fs::remove_dir_all(&base);
        Ok(())
    }
}
