//! Original PBO files handed to the preparer: read-only memory maps, the key
//! derived from their bytes and the keystream that covers bundle chunks.

use anyhow::{bail, ensure, Result};
use std::fs::File;

#[cfg(windows)]
pub(super) struct MmapView {
    ptr: *const u8,
    len: usize,
    mapping: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for MmapView {}
#[cfg(windows)]
unsafe impl Sync for MmapView {}

#[cfg(windows)]
impl MmapView {
    pub(super) fn from_handle(
        handle: windows_sys::Win32::Foundation::HANDLE,
        expected_size: u64,
    ) -> Result<Self> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Storage::FileSystem::GetFileSizeEx;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY,
        };
        unsafe {
            let mut actual_size: i64 = 0;
            ensure!(
                GetFileSizeEx(handle, &mut actual_size) != 0,
                "GetFileSizeEx failed on input handle"
            );
            ensure!(
                actual_size >= 0 && actual_size as u64 == expected_size,
                "input handle size mismatch: got {}, expected {}",
                actual_size,
                expected_size
            );
            if expected_size == 0 {
                return Ok(Self {
                    ptr: std::ptr::null(),
                    len: 0,
                    mapping: std::ptr::null_mut(),
                });
            }
            let mapping = CreateFileMappingW(
                handle,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            );
            ensure!(!mapping.is_null(), "CreateFileMappingW failed");
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, expected_size as usize);
            if view.Value.is_null() {
                CloseHandle(mapping);
                bail!("MapViewOfFile failed");
            }
            Ok(Self {
                ptr: view.Value as *const u8,
                len: expected_size as usize,
                mapping,
            })
        }
    }

    pub(super) fn from_file(file: &File, expected_size: u64) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        Self::from_handle(file.as_raw_handle() as _, expected_size)
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}

#[cfg(windows)]
impl Drop for MmapView {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{UnmapViewOfFile, MEMORY_MAPPED_VIEW_ADDRESS};
        unsafe {
            if !self.ptr.is_null() {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.ptr as *mut _,
                });
            }
            if !self.mapping.is_null() {
                CloseHandle(self.mapping);
            }
        }
    }
}

pub(super) fn compute_pbo_key(mmaps: &[MmapView]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"dodged-dzmp-pbo-key-v1");
    hasher.update(&(mmaps.len() as u32).to_le_bytes());
    for (idx, mmap) in mmaps.iter().enumerate() {
        let data = mmap.as_slice();
        hasher.update(&(idx as u32).to_le_bytes());
        hasher.update(&(data.len() as u64).to_le_bytes());
        let sample = 4096usize.min(data.len());
        hasher.update(&data[..sample]);
        if data.len() > sample * 2 {
            let mid = data.len() / 2;
            hasher.update(&data[mid..mid + sample]);
        }
        if data.len() > sample {
            hasher.update(&data[data.len() - sample..]);
        }
    }
    *hasher.finalize().as_bytes()
}

pub(super) fn xor_keystream(key: &[u8; 32], chunk_idx: u32, buf: &mut [u8]) {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(b"chunk-v1");
    hasher.update(&chunk_idx.to_le_bytes());
    let mut reader = hasher.finalize_xof();
    let mut mask = [0u8; 16384];
    let mut offset = 0usize;
    while offset < buf.len() {
        let n = (buf.len() - offset).min(mask.len());
        reader.fill(&mut mask[..n]);
        for (b, m) in buf[offset..offset + n].iter_mut().zip(&mask[..n]) {
            *b ^= *m;
        }
        offset += n;
    }
}
