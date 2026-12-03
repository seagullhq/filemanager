//! "Open with": the system dialog.

use std::ffi::c_void;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, ensure};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::UI::Shell::{OAIF_EXEC, OPENASINFO, SHOpenWithDialog};
use windows::core::PCWSTR;

use super::{Com, shell_path, wide};

/// Shows the "Open with" dialog of Windows, which opens the file with the chosen
/// application. Blocks until the dialog closes. `owner` is the native handle of
/// the window; its thread must keep handling messages, so do not call this on it.
///
/// Returns `false` if the user cancelled.
pub fn show_dialog(owner: Option<isize>, path: &Path) -> Result<bool> {
    let full = shell_path(path)?;
    ensure!(full.is_file(), "{} is not a file", path.display());
    on_new_thread(|| {
        let _com = Com::init()?;
        let name = wide(&full);
        let info = OPENASINFO {
            pcszFile: PCWSTR(name.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: OAIF_EXEC,
        };
        let owner = owner.map(|handle| HWND(handle as *mut c_void));
        // SAFETY: `info` and the string it points to outlive the call.
        match unsafe { SHOpenWithDialog(owner, &info) } {
            Ok(()) => Ok(true),
            Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
            Err(error) => Err(error).context("Cannot show the Open With dialog"),
        }
    })
}

fn on_new_thread<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(work)
            .join()
            .map_err(|_| anyhow!("The shell operation failed"))?
    })
}

#[cfg(test)]
mod tests {
    use super::show_dialog;
    use crate::shell::TempDir;

    /// Only failures are tested, so that nothing is ever opened.
    #[test]
    fn missing_files_open_nothing() {
        let folder = TempDir::new("open");
        let missing = folder.0.join("missing.txt");
        assert!(show_dialog(None, &missing).is_err());
        assert!(show_dialog(None, &folder.0).is_err());
    }
}
