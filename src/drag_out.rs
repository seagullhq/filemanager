//! Drags files from this window to other applications with the Windows shell.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DROPEFFECT_COPY, IDropSource};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
};
use windows::core::PCWSTR;

/// The native handle of a window.
#[derive(Clone, Copy)]
pub struct Handle(pub isize);

/// A shell item identifier, freed when dropped.
struct Id(*mut ITEMIDLIST);

impl Drop for Id {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `ILCreateFromPathW` and is freed once.
        unsafe { ILFree(Some(self.0)) }
    }
}

fn identify(path: &Path) -> Result<Id> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is a null terminated string that outlives the call.
    let id = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
    ensure!(!id.is_null(), "Cannot drag {}", path.display());
    Ok(Id(id))
}

/// The files in the form that other applications accept.
fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    let ids = paths
        .iter()
        .map(|path| identify(path))
        .collect::<Result<Vec<_>>>()?;
    let pointers: Vec<*const ITEMIDLIST> = ids.iter().map(|id| id.0.cast_const()).collect();
    // SAFETY: the identifiers live until the end of this function, and the array
    // keeps copies of them.
    unsafe {
        SHCreateShellItemArrayFromIDLists(&pointers)
            .and_then(|items| items.BindToHandler(None, &BHID_DataObject))
            .context("Cannot drag these files")
    }
}

/// Runs the drag until the button is released. Call on the thread of the window,
/// which has OLE initialised, while the left button is down.
///
/// Only copying is offered, so that no other application removes the originals.
pub fn drag(window: Handle, paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let data = data_object(paths)?;
    let window = HWND(window.0 as *mut c_void);
    // SAFETY: the window belongs to this thread and `data` outlives the call.
    // Without a drop source the shell provides one, with the usual drag image.
    unsafe { SHDoDragDrop(Some(window), &data, None::<&IDropSource>, DROPEFFECT_COPY) }
        .context("The drag failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::data_object;

    #[test]
    fn files_become_a_data_object() {
        // SAFETY: initialises COM for this test thread only.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .unwrap();
        let file = std::env::temp_dir().join(format!("filemanager-drag-{}", std::process::id()));
        std::fs::write(&file, "drag").unwrap();
        assert!(data_object(std::slice::from_ref(&file)).is_ok());
        std::fs::remove_file(&file).unwrap();
        assert!(data_object(&[file]).is_err());
    }
}
