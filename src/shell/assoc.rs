//! The default application and the type name of a file.

use std::ffi::OsString;
use std::path::Path;

use anyhow::{Result, ensure};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::UI::Shell::{
    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCF_NOTRUNCATE, ASSOCSTR_FRIENDLYAPPNAME, AssocQueryStringW,
    SHFILEINFOW, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
};
use windows::core::{PCWSTR, PWSTR};

use super::{Com, shell_path, wide};

/// The extension of a file with its dot, if it has one.
pub(super) fn dotted_extension(path: &Path) -> Option<OsString> {
    let extension = path.extension().filter(|extension| !extension.is_empty())?;
    let mut dotted = OsString::from(".");
    dotted.push(extension);
    Some(dotted)
}

/// The name of the application that opens files with the extension of `path`.
/// `None` if there is no extension or no default application. Only the name of
/// the file is looked at.
pub fn default_app_name(path: &Path) -> Result<Option<String>> {
    let Some(extension) = dotted_extension(path) else {
        return Ok(None);
    };
    let _com = Com::init()?;
    let extension = wide(extension);
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the strings are null terminated, and `length` is the size of
    // `buffer` in characters.
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN | ASSOCF_NOTRUNCATE,
            ASSOCSTR_FRIENDLYAPPNAME,
            PCWSTR(extension.as_ptr()),
            PCWSTR::null(),
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut length,
        )
    };
    // A failure means that nothing is associated.
    if result.is_err() {
        return Ok(None);
    }
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Ok((end > 0).then(|| String::from_utf16_lossy(&buffer[..end])))
}

/// The type of an item as Explorer names it, such as "Text Document", in the
/// language of the system. The item is not read; `is_dir` says what it is.
pub fn type_name(path: &Path, is_dir: bool) -> Result<String> {
    let _com = Com::init()?;
    let full = wide(shell_path(path)?);
    let attributes = if is_dir {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let mut info = SHFILEINFOW::default();
    // SAFETY: `full` is null terminated and `info` has the size that is passed.
    let found = unsafe {
        SHGetFileInfoW(
            PCWSTR(full.as_ptr()),
            attributes,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        )
    };
    ensure!(found != 0, "Cannot tell the type of {}", path.display());
    // The structure may be packed, so the array is copied out of it.
    let name = info.szTypeName;
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..end]))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{default_app_name, type_name};

    #[test]
    fn items_have_type_names() {
        let file = type_name(Path::new(r"C:\missing\a.txt"), false).unwrap();
        let folder = type_name(Path::new(r"C:\missing\a"), true).unwrap();
        assert!(!file.is_empty() && !folder.is_empty());
        assert_ne!(file, folder);
    }

    #[test]
    fn unknown_extensions_have_no_default_application() {
        let unknown = Path::new("a.filemanager-no-such-type");
        assert_eq!(default_app_name(unknown).unwrap(), None);
        assert_eq!(default_app_name(Path::new("no-extension")).unwrap(), None);
    }
}
