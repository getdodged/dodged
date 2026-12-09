//! Key files: 32 bytes of an Ed25519 seed. A new key is written to a
//! temporary file and renamed, so a crash never leaves a short file; on Unix
//! the file is readable by its owner only, on Windows it inherits the access
//! list of its directory (as the launcher's node key does).
use crate::Error;
use ed25519_dalek::SigningKey;
use std::io::Write;
use std::path::Path;

/// The key of `path`; a missing file is an error.
pub(crate) fn load_key(path: &Path) -> Result<SigningKey, Error> {
    let failed = |source| Error::KeyFile {
        path: path.to_owned(),
        source,
    };
    let seed: [u8; 32] = std::fs::read(path)
        .map_err(failed)?
        .try_into()
        .map_err(|_| Error::BadKeyFile(path.to_owned()))?;
    if seed == [0; 32] {
        return Err(Error::BadKeyFile(path.to_owned()));
    }
    Ok(SigningKey::from_bytes(&seed))
}

/// The Ed25519 key of the file `path`, created with the OS generator when the
/// file does not exist yet. The server key and the invoice key are such files.
pub fn load_or_create_key(path: &Path) -> Result<SigningKey, Error> {
    match load_key(path) {
        Err(Error::KeyFile { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {}
        other => return other,
    }
    let failed = |source| Error::KeyFile {
        path: path.to_owned(),
        source,
    };
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| failed(e.into()))?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let staged = path.with_extension("new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&staged).map_err(failed)?;
    file.write_all(&seed).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    drop(file);
    std::fs::rename(&staged, path).map_err(failed)?;
    Ok(SigningKey::from_bytes(&seed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_created_once_and_a_damaged_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys").join("server.key");
        assert!(matches!(load_key(&path), Err(Error::KeyFile { .. })));
        let key = load_or_create_key(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap().len(), 32);
        assert_eq!(
            load_or_create_key(&path).unwrap().to_bytes(),
            key.to_bytes()
        );
        assert_eq!(load_key(&path).unwrap().to_bytes(), key.to_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(&path, [1u8; 31]).unwrap();
        assert!(matches!(
            load_or_create_key(&path),
            Err(Error::BadKeyFile(_))
        ));
        std::fs::write(&path, [0u8; 32]).unwrap();
        assert!(matches!(load_key(&path), Err(Error::BadKeyFile(_))));
    }
}
