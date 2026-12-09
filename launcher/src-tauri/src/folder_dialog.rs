//! Windows Common Item Dialog, on its own STA thread. No shell command or
//! third-party picker service is involved. See Microsoft Common Item Dialog.
//! Paths the launcher reads come from here, never from the WebView.
use std::path::PathBuf;

/// A folder (`folders`) or a file the user picks; `None` when cancelled.
pub(crate) fn choose(title: &str, folders: bool) -> anyhow::Result<Option<PathBuf>> {
    let title = windows::core::HSTRING::from(title);
    std::thread::spawn(move || unsafe {
        use windows::{
            core::PCWSTR,
            Win32::{
                System::Com::{
                    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
                    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
                },
                UI::Shell::{
                    FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
                    FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
                },
            },
        };
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }
        let _apartment = Apartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let kind = if folders {
            FOS_PICKFOLDERS
        } else {
            FOS_FILEMUSTEXIST
        };
        dialog.SetOptions(
            dialog.GetOptions()? | kind | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR,
        )?;
        dialog.SetTitle(PCWSTR(title.as_ptr()))?;
        if let Err(error) = dialog.Show(None) {
            if error.code().0 as u32 == 0x800704C7 {
                return Ok(None);
            }
            return Err(error.into());
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        // Free COM allocation even when conversion fails.
        let result = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(PathBuf::from(result?)))
    })
    .join()
    .map_err(|_| anyhow::anyhow!("Не удалось открыть выбор папки"))?
}
