//! Authenticode of a file, read offline: a signal the launcher shows — of a
//! new version of itself (`core::updater`) and of the entry EXE of a game in
//! the consent window (`games::consent`). Never required, and it gives the
//! file no right. Also [`digest`]: the hash of a PE image without its
//! signature, by which the updater compares builds (`core::updater`).

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Signature {
    Signed {
        publisher: String,
    },
    Unsigned,
    /// The signature is there but did not verify.
    Invalid {
        code: String,
    },
}

impl Signature {
    pub fn text(&self) -> String {
        match self {
            Signature::Signed { publisher } => format!("подписано: {publisher}"),
            Signature::Unsigned => "без подписи Authenticode".to_owned(),
            Signature::Invalid { code } => {
                format!("подпись Authenticode не прошла проверку ({code})")
            }
        }
    }
}

/// `WinVerifyTrust` of one file, offline (no revocation check, cached URLs
/// only), and the signer's name.
pub fn authenticode(path: &Path) -> Signature {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::TRUST_E_NOSIGNATURE;
    use windows_sys::Win32::Security::WinTrust::*;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and `file` outlive both calls; the state is closed.
    let (status, publisher) = unsafe {
        let status = WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            &mut data as *mut _ as *mut _,
        );
        let publisher = if status == 0 {
            signer(data.hWVTStateData)
        } else {
            None
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            &mut data as *mut _ as *mut _,
        );
        (status, publisher)
    };
    match status {
        0 => Signature::Signed {
            publisher: publisher.unwrap_or_else(|| "издатель не прочитан".to_owned()),
        },
        TRUST_E_NOSIGNATURE => Signature::Unsigned,
        code => Signature::Invalid {
            code: format!("0x{:08X}", code as u32),
        },
    }
}

/// The simple display name of the leaf certificate of the first signer.
unsafe fn signer(state: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{
        CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    };
    use windows_sys::Win32::Security::WinTrust::*;
    let data = WTHelperProvDataFromStateData(state);
    if data.is_null() {
        return None;
    }
    let sgnr = WTHelperGetProvSignerFromChain(data, 0, 0, 0);
    if sgnr.is_null() {
        return None;
    }
    let cert = WTHelperGetProvCertFromChain(sgnr, 0);
    if cert.is_null() || (*cert).pCert.is_null() {
        return None;
    }
    let mut name = [0u16; 256];
    let n = CertGetNameStringW(
        (*cert).pCert,
        CERT_NAME_SIMPLE_DISPLAY_TYPE,
        0,
        std::ptr::null(),
        name.as_mut_ptr(),
        name.len() as u32,
    ) as usize;
    // The name comes from the certificate: one rule of hidden characters.
    (n > 1).then(|| dodged_sdk_proto::text::clean(&String::from_utf16_lossy(&name[..n - 1])))
}

/// Authenticode SHA-256 of a PE image, as `tools/launcher_digest.py` counts
/// it (Microsoft's «Windows Authenticode Portable Executable Signature
/// Format»): the file without the CheckSum field, the certificate table
/// entry and the certificates — a signature added after the build does not
/// change it. None — not a PE image this reads.
pub fn digest(data: &[u8]) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let u16_at = |at: usize| Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let dodged_core::game::pe::Header {
        optional,
        directories,
        table,
        sections,
        ..
    } = dodged_core::game::pe::header(data)?;
    let (checksum, entry) = (optional + 64, directories + 8 * 4);
    let headers = u32_at(optional + 60)? as usize;
    let (address, certificates) = (u32_at(entry)? as usize, u32_at(entry + 4)? as usize);
    // The certificate table: WIN_CERTIFICATE entries (revision 2.0), 8-aligned,
    // exactly to the end of the file. Bytes appended to a PE are not a signature.
    if certificates > 0 {
        if address.checked_add(certificates)? != data.len() || address % 8 != 0 {
            return None;
        }
        let mut at = address;
        while at < data.len() {
            let length = u32_at(at)? as usize;
            if length < 8 || u16_at(at + 4)? != 0x0200 {
                return None;
            }
            at = at.checked_add(length.div_ceil(8) * 8)?;
        }
        if at != data.len() {
            return None;
        }
    }
    let mut digest = Sha256::new();
    digest.update(data.get(..checksum)?);
    digest.update(data.get(checksum + 4..entry)?);
    digest.update(data.get(entry + 8..headers)?);
    // The sections by their place in the file: (pointer, size).
    let mut raw = (0..sections)
        .map(|i| {
            Some((
                u32_at(table + 40 * i + 20)? as usize,
                u32_at(table + 40 * i + 16)? as usize,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    raw.sort_unstable();
    let mut hashed = headers;
    for (pointer, size) in raw {
        digest.update(data.get(pointer..pointer.checked_add(size)?)?);
        hashed += size;
    }
    digest.update(data.get(hashed..data.len().checked_sub(certificates)?)?);
    Some(digest.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::digest;

    /// The test binary on the 8-byte grid, zeros added as signtool adds them:
    /// a certificate table starts there.
    fn test_binary() -> Vec<u8> {
        let mut exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        exe.resize(exe.len().next_multiple_of(8), 0);
        exe
    }

    /// A signature added after the build — a new CheckSum, the certificate
    /// table entry and the certificates at the end — leaves the digest; a
    /// changed byte of code does not.
    #[test]
    fn digest_ignores_the_signature_only() {
        let exe = test_binary();
        let before = digest(&exe).expect("a PE image");
        let u32_at =
            |data: &[u8], at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let optional = u32_at(&exe, 0x3C) as usize + 24;
        let entry = optional + 112 + 8 * 4;
        assert_eq!(u32_at(&exe, entry + 4), 0, "the test binary is not signed");
        let mut signed = exe.clone();
        signed[optional + 64..optional + 68].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        // One WIN_CERTIFICATE: dwLength 64, revision 2.0, PKCS#7.
        let mut certificates = vec![0xA5u8; 64];
        certificates[..8].copy_from_slice(&[64, 0, 0, 0, 0x00, 0x02, 0x02, 0x00]);
        signed[entry..entry + 4].copy_from_slice(&(exe.len() as u32).to_le_bytes());
        signed[entry + 4..entry + 8].copy_from_slice(&(certificates.len() as u32).to_le_bytes());
        signed.extend_from_slice(&certificates);
        assert_eq!(digest(&signed), Some(before));
        let headers = u32_at(&exe, optional + 60) as usize;
        let mut changed = exe.clone();
        changed[headers + 16] ^= 1;
        assert_ne!(digest(&changed), Some(before));
        assert_eq!(digest(b"not a PE"), None);
    }

    /// A range outside the file, or a table that is not a signature, gives
    /// None, as in `tools/launcher_digest.py` (the same cases are in
    /// tools/tests/test_launcher_digest.py).
    #[test]
    fn digest_refuses_ranges_outside_the_file() {
        let exe = test_binary();
        assert!(digest(&exe).is_some());
        assert_eq!(digest(&exe[..exe.len() / 2]), None);
        let optional = u32::from_le_bytes(exe[0x3C..0x40].try_into().unwrap()) as usize + 24;
        let entry = optional + 112 + 8 * 4;
        let mut broken = exe.clone();
        broken[entry + 4..entry + 8].copy_from_slice(&(exe.len() as u32).to_le_bytes());
        assert_eq!(digest(&broken), None);
        // Bytes appended and named as the table are not a signature.
        let mut padded = exe.clone();
        padded[entry..entry + 4].copy_from_slice(&(exe.len() as u32).to_le_bytes());
        padded[entry + 4..entry + 8].copy_from_slice(&17_000u32.to_le_bytes());
        padded.extend_from_slice(&[0xEF; 17_000]);
        assert_eq!(digest(&padded), None);
    }
}
