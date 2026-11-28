//! "Open with": the applications that can open a file, and the system dialog.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, ensure};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, S_OK};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::UI::Shell::{
    ASSOC_FILTER_NONE, BHID_DataObject, IAssocHandler, IShellItem, OAIF_EXEC, OPENASINFO,
    SHAssocEnumHandlers, SHCreateItemFromParsingName, SHOpenWithDialog,
};
use windows::core::{PCWSTR, PWSTR};

use super::assoc::dotted_extension;
use super::{Com, shell_path, take_string, wide};

/// An application that can open a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    /// Identifies the handler: usually the path of the program, for a packaged
    /// application its name.
    pub id: String,
    /// The name to show.
    pub name: String,
    /// The file (or resource) that holds the icon, and the index inside it.
    pub icon: Option<(PathBuf, i32)>,
    /// Whether Windows recommends it for this type.
    pub recommended: bool,
}

/// The handlers of an extension. COM must be initialised.
fn enumerate(path: &Path) -> Result<Vec<IAssocHandler>> {
    const FAILED: &str = "Cannot list the applications for this file";
    let Some(extension) = dotted_extension(path) else {
        return Ok(Vec::new());
    };
    let extension = wide(extension);
    // SAFETY: `extension` is null terminated and outlives the call.
    let list = unsafe { SHAssocEnumHandlers(PCWSTR(extension.as_ptr()), ASSOC_FILTER_NONE) }
        .context(FAILED)?;
    let mut handlers = Vec::new();
    loop {
        let mut next = [None];
        let mut fetched = 0;
        // SAFETY: the array has room for the one handler that is asked for.
        unsafe { list.Next(&mut next, Some(&mut fetched)) }.context(FAILED)?;
        match next[0].take() {
            Some(handler) if fetched == 1 => handlers.push(handler),
            _ => return Ok(handlers),
        }
    }
}

/// `None` for a handler that cannot say what it is.
fn describe(handler: &IAssocHandler) -> Option<Handler> {
    // SAFETY: the returned strings are allocated for the caller, who frees them.
    unsafe {
        let id = take_string(handler.GetName().ok()?);
        let name = take_string(handler.GetUIName().ok()?);
        let mut location = PWSTR::null();
        let mut index = 0;
        let icon = match handler.GetIconLocation(&mut location, &mut index) {
            Ok(()) if !location.is_null() => {
                Some(take_string(location)).filter(|text| !text.is_empty())
            }
            _ => None,
        };
        Some(Handler {
            id,
            name,
            icon: icon.map(|file| (PathBuf::from(file), index)),
            // `S_FALSE` means "not recommended" and is not an error.
            recommended: handler.IsRecommended() == S_OK,
        })
    }
}

/// The applications that can open `path`, recommended ones first, then by name.
/// Empty for a file without an extension.
pub fn handlers(path: &Path) -> Result<Vec<Handler>> {
    let _com = Com::init()?;
    let mut found: Vec<Handler> = enumerate(path)?.iter().filter_map(describe).collect();
    found.sort_by_cached_key(|handler| (!handler.recommended, handler.name.to_lowercase()));
    Ok(found)
}

/// Opens `path` with the handler that has this [`Handler::id`].
pub fn open_with(path: &Path, id: &str) -> Result<()> {
    let full = shell_path(path)?;
    ensure!(full.is_file(), "{} is not a file", path.display());
    // A thread of its own gives the single threaded apartment that handlers expect.
    on_new_thread(|| {
        let _com = Com::init()?;
        let handler = enumerate(&full)?
            .into_iter()
            .find(|handler| describe(handler).is_some_and(|found| found.id == id))
            .context("This application is no longer available")?;
        let name = wide(&full);
        // SAFETY: `name` is null terminated and outlives the calls.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)
                .context("Cannot find the file")?;
            let data: IDataObject = item
                .BindToHandler(None, &BHID_DataObject)
                .context("Cannot open this file")?;
            handler.Invoke(&data).context("Cannot open the application")
        }
    })
}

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
    use std::path::Path;

    use super::{handlers, open_with, show_dialog};
    use crate::shell::TempDir;

    #[test]
    fn handlers_are_listed_with_recommended_ones_first() {
        let found = handlers(Path::new("a.txt")).unwrap();
        assert!(found.iter().all(|h| !h.id.is_empty() && !h.name.is_empty()));
        assert!(found.is_sorted_by_key(|h| !h.recommended));
        assert!(handlers(Path::new("no-extension")).unwrap().is_empty());
    }

    /// Only failures are tested, so that nothing is ever opened.
    #[test]
    fn missing_files_and_unknown_handlers_open_nothing() {
        let folder = TempDir::new("open");
        let missing = folder.0.join("missing.txt");
        assert!(open_with(&missing, "anything").is_err());
        assert!(show_dialog(None, &missing).is_err());
        assert!(show_dialog(None, &folder.0).is_err());
        let file = folder.0.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        assert!(open_with(&file, "filemanager-no-such-handler").is_err());
    }
}
