//! Native Win32 COM file/folder pickers and received-folder helpers for Velox Ag-Sync.
//!
//! All COM dialogs execute inside a dedicated STA (`COINIT_APARTMENTTHREADED`) thread with RAII
//! cleanup so the viewer's 60–144 FPS Direct3D 11 video message loop is never blocked.

#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;

/// Returns the default local directory where files/projects received from a remote peer are saved:
/// `<USERPROFILE>\Downloads\Velox Received` (or `<USERPROFILE>\Desktop\Velox Received`, fallback temp).
pub fn default_client_receive_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
    {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads.join("Velox Received");
        }
        let desktop = home.join("Desktop");
        if desktop.is_dir() {
            return desktop.join("Velox Received");
        }
        return home.join("Velox Received");
    }
    std::env::temp_dir().join("Velox Received")
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::thread;

    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, ShellExecuteW, FOS_ALLOWMULTISELECT,
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    struct ComStaGuard {
        should_uninit: bool,
    }

    impl ComStaGuard {
        fn enter() -> Result<Self, String> {
            // SAFETY: Initializes COM apartment for the current thread; pairs with `CoUninitialize`
            // ONLY when `S_OK` or `S_FALSE` was returned.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(format!("CoInitializeEx failed: {hr:?}"))
            }
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: Matches a prior successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct CoTaskMemGuard(*mut c_void);

    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Frees memory allocated by COM `IShellItem::GetDisplayName`.
                unsafe { CoTaskMemFree(Some(self.0)) };
            }
        }
    }

    fn is_cancelled_error(err: &windows::core::Error) -> bool {
        err.code() == ERROR_CANCELLED.to_hresult()
    }

    fn shell_item_to_path(item: &IShellItem) -> Option<PathBuf> {
        // SAFETY: Requests a filesystem path allocated by COM (`CoTaskMemFree` in `CoTaskMemGuard`).
        let pwstr: PWSTR = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
        if pwstr.is_null() {
            return None;
        }
        let _free_guard = CoTaskMemGuard(pwstr.0.cast());
        // SAFETY: `pwstr` is a valid NUL-terminated UTF-16 string owned until `_free_guard` drops.
        let mut len = 0usize;
        unsafe {
            while *pwstr.0.add(len) != 0 {
                len += 1;
                if len > 32_768 {
                    return None;
                }
            }
            let slice = std::slice::from_raw_parts(pwstr.0, len);
            let os = OsString::from_wide(slice);
            let path = PathBuf::from(os);
            if path.as_os_str().is_empty() {
                None
            } else {
                Some(path)
            }
        }
    }

    fn to_wide_nul_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pick_files_on_current_sta_thread(title: &str) -> Vec<PathBuf> {
        let Ok(_com) = ComStaGuard::enter() else {
            return Vec::new();
        };
        let dialog: IFileOpenDialog =
            match unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) } {
                Ok(d) => d,
                Err(err) => {
                    tracing::warn!(error = %err, "CoCreateInstance(FileOpenDialog) failed");
                    return Vec::new();
                }
            };

        let title_w = to_wide_nul_str(title);
        let _ = unsafe { dialog.SetTitle(PCWSTR::from_raw(title_w.as_ptr())) };

        let mut opts = unsafe { dialog.GetOptions() }.unwrap_or_default();
        opts |= FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM;
        if let Err(err) = unsafe { dialog.SetOptions(opts) } {
            tracing::warn!(error = %err, "IFileOpenDialog::SetOptions(files) failed");
            return Vec::new();
        }

        // Passing `HWND::default()` on a dedicated STA thread guarantees zero cross-thread
        // modal input-queue deadlock with the viewer's D3D11 video pump.
        if let Err(err) = unsafe { dialog.Show(HWND::default()) } {
            if !is_cancelled_error(&err) {
                tracing::warn!(error = %err, "IFileOpenDialog::Show(files) failed");
            }
            return Vec::new();
        }

        let Ok(items) = (unsafe { dialog.GetResults() }) else {
            return Vec::new();
        };
        let count = unsafe { items.GetCount() }.unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            if let Ok(item) = unsafe { items.GetItemAt(idx) } {
                if let Some(path) = shell_item_to_path(&item) {
                    out.push(path);
                }
            }
        }
        out
    }

    fn pick_folder_on_current_sta_thread(title: &str) -> Option<PathBuf> {
        let _com = ComStaGuard::enter().ok()?;
        let dialog: IFileOpenDialog =
            match unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) } {
                Ok(d) => d,
                Err(err) => {
                    tracing::warn!(error = %err, "CoCreateInstance(FileOpenDialog/folder) failed");
                    return None;
                }
            };

        let title_w = to_wide_nul_str(title);
        let _ = unsafe { dialog.SetTitle(PCWSTR::from_raw(title_w.as_ptr())) };

        let mut opts = unsafe { dialog.GetOptions() }.unwrap_or_default();
        opts |= FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM;
        if let Err(err) = unsafe { dialog.SetOptions(opts) } {
            tracing::warn!(error = %err, "IFileOpenDialog::SetOptions(folder) failed");
            return None;
        }

        if let Err(err) = unsafe { dialog.Show(HWND::default()) } {
            if !is_cancelled_error(&err) {
                tracing::warn!(error = %err, "IFileOpenDialog::Show(folder) failed");
            }
            return None;
        }

        let item = unsafe { dialog.GetResult() }.ok()?;
        shell_item_to_path(&item)
    }

    /// Opens the native Win32 multi-file picker on a dedicated STA thread and returns selected paths.
    pub fn pick_files_to_send(_owner: HWND) -> Vec<PathBuf> {
        let title = crate::i18n::tr("Velox Ag-Sync — Seleziona file da inviare");
        thread::Builder::new()
            .name("velox-file-picker".to_owned())
            .spawn(move || pick_files_on_current_sta_thread(title))
            .ok()
            .and_then(|jh| jh.join().ok())
            .unwrap_or_default()
    }

    /// Opens the native Win32 folder picker on a dedicated STA thread and returns the chosen directory.
    pub fn pick_folder_to_send(_owner: HWND) -> Option<PathBuf> {
        let title = crate::i18n::tr("Velox Ag-Sync — Seleziona cartella progetto da inviare");
        thread::Builder::new()
            .name("velox-folder-picker".to_owned())
            .spawn(move || pick_folder_on_current_sta_thread(title))
            .ok()
            .and_then(|jh| jh.join().ok())
            .flatten()
    }

    /// Opens `path` in Windows File Explorer via `ShellExecuteW("open", ...)`, creating the
    /// directory first if it does not yet exist.
    pub fn open_folder_in_explorer(path: &Path) {
        if let Err(err) = std::fs::create_dir_all(path) {
            tracing::warn!(path = %path.display(), error = %err, "failed to create folder before opening in Explorer");
        }
        let mut wide_path: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide_path.is_empty() || wide_path.contains(&0) {
            return;
        }
        wide_path.push(0);
        let verb = to_wide_nul_str("open");
        // SAFETY: `verb` and `wide_path` are valid NUL-terminated UTF-16 buffers.
        let result = unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR::from_raw(verb.as_ptr()),
                PCWSTR::from_raw(wide_path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (result.0 as isize) <= 32 {
            tracing::warn!(
                path = %path.display(),
                code = result.0 as isize,
                "ShellExecuteW failed to open folder in Explorer"
            );
        }
    }
}

#[cfg(windows)]
pub use win_impl::{open_folder_in_explorer, pick_files_to_send, pick_folder_to_send};

#[cfg(not(windows))]
pub fn open_folder_in_explorer(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_client_receive_dir_ends_with_velox_received() {
        let dir = default_client_receive_dir();
        assert_eq!(
            dir.file_name().and_then(|n| n.to_str()),
            Some("Velox Received")
        );
        assert!(dir.is_absolute());
    }
}
