//! Windows shell features: "Open with", associations, icons and thumbnails,
//! ejecting drives and restoring from the Recycle Bin.
//!
//! Every function here can block, on a slow drive or in a third party shell
//! extension, so the window should call them from a background thread.

// The window does not use these modules yet.
#![allow(dead_code)]

pub mod assoc;
pub mod eject;
pub mod images;
pub mod open_with;
pub mod recycle;

use std::ffi::OsStr;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::PWSTR;

/// COM initialised on the current thread for as long as this value lives.
struct Com {
    owned: bool,
    /// COM belongs to a thread, so this value must not move to another one.
    _thread: PhantomData<*const ()>,
}

impl Com {
    fn init() -> Result<Self> {
        // SAFETY: a successful call is balanced in `drop` on the same thread.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        // The thread already uses the other threading model, which works too.
        let owned = result != RPC_E_CHANGED_MODE;
        if owned {
            result.ok().context("Cannot initialise COM")?;
        }
        Ok(Self {
            owned,
            _thread: PhantomData,
        })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: balances the successful call in `init`.
            unsafe { CoUninitialize() }
        }
    }
}

/// A null terminated UTF-16 copy of `text`.
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// The absolute form of `path` that the shell understands. The shell does not
/// accept the `\\?\` prefix that `canonicalize` adds.
fn shell_path(path: &Path) -> Result<PathBuf> {
    let full =
        std::path::absolute(path).with_context(|| format!("Invalid path: {}", path.display()))?;
    let Some(text) = full.to_str() else {
        return Ok(full);
    };
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{share}")));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => Ok(PathBuf::from(rest)),
        _ => Ok(full),
    }
}

/// Copies a string that the shell allocated, then frees it.
///
/// # Safety
///
/// `text` must be a null terminated string from the COM task allocator, and must
/// not be used afterwards.
unsafe fn take_string(text: PWSTR) -> String {
    // SAFETY: guaranteed by the caller.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        copy
    }
}

/// A folder for one test, removed when dropped.
#[cfg(test)]
struct TempDir(PathBuf);

#[cfg(test)]
impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "filemanager-shell-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::shell_path;

    #[test]
    fn verbatim_prefixes_are_removed() {
        let plain = |path: &str| shell_path(Path::new(path)).unwrap();
        assert_eq!(plain(r"\\?\C:\dir\a.txt"), Path::new(r"C:\dir\a.txt"));
        assert_eq!(plain(r"\\?\UNC\host\share\a"), Path::new(r"\\host\share\a"));
        assert_eq!(plain("C:/dir/a.txt"), Path::new(r"C:\dir\a.txt"));
        assert!(shell_path(Path::new("")).is_err());
    }
}
