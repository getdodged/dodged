//! Values under `HKEY_CURRENT_USER`: the one place that touches the
//! registry. `links` writes the scheme of links with it, `autostart` the
//! entry of the start with Windows, `setup` the entry of the installed
//! programs.

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER,
    REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// None: no such value, not a string, or longer than any value of ours.
pub fn read(key: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: NUL-terminated names and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..bytes as usize / 2]);
    Some(text.trim_end_matches('\0').to_owned())
}

/// Creates the key when it is not there.
pub fn write(key: &str, name: &str, value: &str) -> std::io::Result<()> {
    let value = wide(value);
    // SAFETY: NUL-terminated strings that live through the call.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            std::mem::size_of_val(value.as_slice()) as u32,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code as i32)),
    }
}

/// A value that is not there is already removed.
pub fn remove(key: &str, name: &str) -> std::io::Result<()> {
    // SAFETY: NUL-terminated names that live through the call.
    let status =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code as i32)),
    }
}

/// None: no such value, or not a number.
pub fn read_number(key: &str, name: &str) -> Option<u32> {
    let mut number = 0u32;
    let mut bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated names and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut number as *mut u32).cast(),
            &mut bytes,
        )
    };
    (status == ERROR_SUCCESS).then_some(number)
}

/// Creates the key when it is not there.
pub fn write_number(key: &str, name: &str, value: u32) -> std::io::Result<()> {
    // SAFETY: NUL-terminated names and four bytes that live through the call.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            REG_DWORD,
            (&value as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code as i32)),
    }
}

/// A key with everything under it: the entries the uninstall takes back,
/// and the keys of the tests.
pub fn remove_tree(key: &str) {
    // SAFETY: a NUL-terminated name that lives through the call.
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(key).as_ptr()) };
}
