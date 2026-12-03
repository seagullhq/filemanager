//! Owner, access entries and attributes of a file or folder, and simple edits.
//!
//! Edits never follow links. They change one item unless `recursive` is set,
//! and a recursive edit also skips links inside the tree. An allow entry added
//! here applies to the item only, with no inheritance to its children.
//! Removing an allow entry removes only the explicit ones: inherited entries
//! and deny entries stay.

use std::ffi::{OsStr, c_void};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::{addr_of, null, null_mut};

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx, AddAce,
    DACL_SECURITY_INFORMATION, EqualSid, GetAce, InitializeAcl, LookupAccountNameW,
    LookupAccountSidW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SID_NAME_USE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    SetFileAttributesW,
};

/// ACE types for allow and deny entries.
const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
/// Set on entries that come from a parent folder.
const INHERITED_ACE: u8 = 0x10;

// Access masks of the common file rights.
const READ_MASK: u32 = 0x0012_0089;
const WRITE_MASK: u32 = 0x0012_0116;
const READ_EXECUTE_MASK: u32 = 0x0012_00A9;
const MODIFY_MASK: u32 = 0x0013_01BF;
const FULL_CONTROL_MASK: u32 = 0x001F_01FF;

/// Room for one more allow entry: its header, mask and a SID of at most 68 bytes.
const NEW_ENTRY_ROOM: usize = 256;

/// The owner and access entries of an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Security {
    /// Account name such as `DOMAIN\user`, or the SID text when the name is unknown.
    pub owner: String,
    /// False when the item has no access list at all, which means full access for everyone.
    pub has_access_list: bool,
    pub entries: Vec<AccessEntry>,
}

/// One entry of the access list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessEntry {
    pub trustee: String,
    pub kind: AccessKind,
    /// Rights in words such as "Modify", or the raw mask when it is none of the known sets.
    pub rights: String,
    pub mask: u32,
    pub inherited: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    Allow,
    Deny,
}

/// The flags of an item, as the file system keeps them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attributes {
    pub read_only: bool,
    pub hidden: bool,
    pub system: bool,
    pub archive: bool,
    pub directory: bool,
    /// True for symbolic links and junctions.
    pub link: bool,
}

/// Rights that an allow entry can give.
// Access list editing is ready but the window only toggles read-only.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rights {
    Read,
    ReadExecute,
    Modify,
    FullControl,
}

impl Rights {
    fn mask(self) -> u32 {
        match self {
            Rights::Read => READ_MASK,
            Rights::ReadExecute => READ_EXECUTE_MASK,
            Rights::Modify => MODIFY_MASK,
            Rights::FullControl => FULL_CONTROL_MASK,
        }
    }
}

/// One edit. Several can be given together and are applied in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Sets or clears the read-only flag.
    ReadOnly(bool),
    /// Sets or clears the hidden flag.
    // Not offered by the window yet.
    #[cfg_attr(not(test), allow(dead_code))]
    Hidden(bool),
    /// Adds an explicit allow entry for an account, such as `Everyone` or `DOMAIN\user`.
    // Not offered by the window yet.
    #[cfg_attr(not(test), allow(dead_code))]
    Allow { trustee: String, rights: Rights },
    /// Removes the explicit allow entries of an account. Fails if there are none.
    // Not offered by the window yet.
    #[cfg_attr(not(test), allow(dead_code))]
    RemoveAllow { trustee: String },
}

/// What an edit did. `failed` lists items that could not be changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditReport {
    pub changed: u64,
    pub skipped_links: u64,
    pub failed: Vec<(PathBuf, String)>,
}

/// Reads the owner and the access list of `path`.
pub fn read_security(path: &Path) -> Result<Security> {
    let descriptor = read_descriptor(path, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION)?;
    let owner = if descriptor.owner.is_null() {
        String::new()
    } else {
        account_name(descriptor.owner)
    };
    let has_access_list = !descriptor.dacl.is_null();
    let mut entries = Vec::new();
    if has_access_list {
        for ace in unsafe { ace_list(descriptor.dacl) } {
            let header = unsafe { &*(ace as *const ACE_HEADER) };
            let kind = match header.AceType {
                ACCESS_ALLOWED => AccessKind::Allow,
                ACCESS_DENIED => AccessKind::Deny,
                _ => continue,
            };
            // Allow and deny entries share this layout; the SID follows the mask.
            let body = ace as *const ACCESS_ALLOWED_ACE;
            let mask = unsafe { (*body).Mask };
            let sid = unsafe { addr_of!((*body).SidStart) as PSID };
            entries.push(AccessEntry {
                trustee: account_name(sid),
                kind,
                rights: rights_name(mask),
                mask,
                inherited: header.AceFlags & INHERITED_ACE != 0,
            });
        }
    }
    Ok(Security {
        owner,
        has_access_list,
        entries,
    })
}

/// Reads the flags of `path` without following a link.
pub fn read_attributes(path: &Path) -> Result<Attributes> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    let bits = metadata.file_attributes();
    Ok(Attributes {
        read_only: bits & FILE_ATTRIBUTE_READONLY != 0,
        hidden: bits & FILE_ATTRIBUTE_HIDDEN != 0,
        system: bits & FILE_ATTRIBUTE_SYSTEM != 0,
        archive: bits & FILE_ATTRIBUTE_ARCHIVE != 0,
        directory: metadata.is_dir(),
        link: is_link(&metadata),
    })
}

/// Applies `changes` to `path`. Without `recursive` only `path` changes. With
/// it, every entry below `path` changes too, and links are skipped.
///
/// A link at `path` is refused. Failures on single items are collected in the
/// report, and the other items still change.
pub fn edit(path: &Path, changes: &[Change], recursive: bool) -> Result<EditReport> {
    if changes.is_empty() {
        bail!("no change was given");
    }
    for change in changes {
        match change {
            Change::Allow { trustee, .. } | Change::RemoveAllow { trustee }
                if trustee.trim().is_empty() =>
            {
                bail!("the account name is empty");
            }
            _ => {}
        }
    }
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if is_link(&metadata) {
        bail!("{} is a link; its target is not changed", path.display());
    }

    let mut report = EditReport::default();
    if !recursive {
        apply_to_item(path, changes)?;
        report.changed = 1;
        return Ok(report);
    }
    for entry in walkdir::WalkDir::new(path).follow_links(false) {
        match entry {
            Err(error) => {
                let location = error.path().unwrap_or(path).to_path_buf();
                report.failed.push((location, error.to_string()));
            }
            Ok(entry) => {
                let metadata = match entry.metadata() {
                    Ok(metadata) => metadata,
                    Err(error) => {
                        report
                            .failed
                            .push((entry.path().to_path_buf(), error.to_string()));
                        continue;
                    }
                };
                if is_link(&metadata) {
                    report.skipped_links += 1;
                    continue;
                }
                match apply_to_item(entry.path(), changes) {
                    Ok(()) => report.changed += 1,
                    Err(error) => report
                        .failed
                        .push((entry.path().to_path_buf(), format!("{error:#}"))),
                }
            }
        }
    }
    Ok(report)
}

/// Applies the flag changes, then the access-list changes, to one item.
fn apply_to_item(path: &Path, changes: &[Change]) -> Result<()> {
    let mut read_only = None;
    let mut hidden = None;
    let mut acl_changes = Vec::new();
    for change in changes {
        match change {
            Change::ReadOnly(value) => read_only = Some(*value),
            Change::Hidden(value) => hidden = Some(*value),
            other => acl_changes.push(other),
        }
    }
    if read_only.is_some() || hidden.is_some() {
        set_flags(path, read_only, hidden)?;
    }
    if !acl_changes.is_empty() {
        edit_access_list(path, &acl_changes)?;
    }
    Ok(())
}

/// Sets the read-only and hidden flags and keeps the others.
fn set_flags(path: &Path, read_only: Option<bool>, hidden: Option<bool>) -> Result<()> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if is_link(&metadata) {
        bail!("{} is a link; its flags are not changed", path.display());
    }
    let mut bits = metadata.file_attributes() & !FILE_ATTRIBUTE_DIRECTORY;
    apply_flag(&mut bits, FILE_ATTRIBUTE_READONLY, read_only);
    apply_flag(&mut bits, FILE_ATTRIBUTE_HIDDEN, hidden);
    if bits == 0 {
        bits = FILE_ATTRIBUTE_NORMAL;
    }
    let wide = wide(path.as_os_str());
    let ok = unsafe { SetFileAttributesW(wide.as_ptr(), bits) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("cannot change the flags of {}", path.display()));
    }
    Ok(())
}

fn apply_flag(bits: &mut u32, flag: u32, value: Option<bool>) {
    match value {
        Some(true) => *bits |= flag,
        Some(false) => *bits &= !flag,
        None => {}
    }
}

/// Rebuilds the access list with the changes and writes it back.
fn edit_access_list(path: &Path, changes: &[&Change]) -> Result<()> {
    let descriptor = read_descriptor(path, DACL_SECURITY_INFORMATION)?;
    if descriptor.dacl.is_null() {
        bail!("{} has no access list; it is not changed", path.display());
    }

    // Resolve every account first, so a bad name fails before anything is written.
    let mut trustees = Vec::new();
    for change in changes {
        match change {
            Change::Allow { trustee, .. } | Change::RemoveAllow { trustee } => {
                trustees.push(account_sid(trustee)?);
            }
            _ => trustees.push(Vec::new()),
        }
    }

    let old_size = unsafe { (*descriptor.dacl).AclSize } as usize;
    let capacity = old_size + NEW_ENTRY_ROOM;
    let mut buffer = vec![0u32; capacity.div_ceil(4)];
    let new_acl = buffer.as_mut_ptr() as *mut ACL;
    if unsafe { InitializeAcl(new_acl, capacity as u32, ACL_REVISION) } == 0 {
        return Err(std::io::Error::last_os_error()).context("cannot start a new access list");
    }

    // Copy the entries that stay, skipping explicit allow entries of removed accounts.
    let mut removed = vec![0u64; changes.len()];
    for ace in unsafe { ace_list(descriptor.dacl) } {
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        let body = ace as *const ACCESS_ALLOWED_ACE;
        let sid = unsafe { addr_of!((*body).SidStart) as PSID };
        let mut drop_entry = false;
        if header.AceType == ACCESS_ALLOWED && header.AceFlags & INHERITED_ACE == 0 {
            for (index, change) in changes.iter().enumerate() {
                if let Change::RemoveAllow { .. } = change {
                    let trustee = &trustees[index];
                    if unsafe { EqualSid(sid, trustee.as_ptr() as PSID) } != 0 {
                        drop_entry = true;
                        removed[index] += 1;
                    }
                }
            }
        }
        if !drop_entry {
            let ok = unsafe {
                AddAce(
                    new_acl,
                    ACL_REVISION,
                    u32::MAX,
                    ace.cast::<c_void>(),
                    header.AceSize as u32,
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error()).context("cannot copy an access entry");
            }
        }
    }

    for (index, change) in changes.iter().enumerate() {
        match change {
            Change::Allow { rights, .. } => {
                let sid = trustees[index].as_ptr() as PSID;
                let ok =
                    unsafe { AddAccessAllowedAceEx(new_acl, ACL_REVISION, 0, rights.mask(), sid) };
                if ok == 0 {
                    return Err(std::io::Error::last_os_error())
                        .context("cannot add an access entry");
                }
            }
            Change::RemoveAllow { trustee } if removed[index] == 0 => {
                bail!(
                    "{trustee} has no explicit allow entry on {}",
                    path.display()
                );
            }
            _ => {}
        }
    }

    let wide = wide(path.as_os_str());
    let status = unsafe {
        SetNamedSecurityInfoW(
            wide.as_ptr() as *mut u16,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_acl,
            null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        bail!(
            "cannot write the access list of {}: Windows error {status}",
            path.display()
        );
    }
    Ok(())
}

/// The security descriptor of `path` with the parts asked for. It is freed on drop.
struct Descriptor {
    raw: PSECURITY_DESCRIPTOR,
    owner: PSID,
    dacl: *mut ACL,
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { LocalFree(self.raw as HLOCAL) };
        }
    }
}

fn read_descriptor(path: &Path, information: u32) -> Result<Descriptor> {
    let wide = wide(path.as_os_str());
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut raw: PSECURITY_DESCRIPTOR = null_mut();
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            information,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut raw,
        )
    };
    if status != ERROR_SUCCESS {
        bail!(
            "cannot read the security of {}: Windows error {status}",
            path.display()
        );
    }
    Ok(Descriptor { raw, owner, dacl })
}

/// The pointers to the entries of an access list, in order.
///
/// # Safety
/// `acl` must point to a valid access list that stays alive while the result is used.
unsafe fn ace_list(acl: *mut ACL) -> Vec<*mut c_void> {
    let count = unsafe { (*acl).AceCount };
    let mut entries = Vec::with_capacity(count as usize);
    for index in 0..count as u32 {
        let mut ace: *mut c_void = null_mut();
        if unsafe { GetAce(acl, index, &mut ace) } != 0 {
            entries.push(ace);
        }
    }
    entries
}

/// The account name of a SID, or its text form when the name cannot be found.
fn account_name(sid: PSID) -> String {
    let mut name = [0u16; 256];
    let mut domain = [0u16; 256];
    let mut name_length = name.len() as u32;
    let mut domain_length = domain.len() as u32;
    let mut kind: SID_NAME_USE = 0;
    let found = unsafe {
        LookupAccountSidW(
            null(),
            sid,
            name.as_mut_ptr(),
            &mut name_length,
            domain.as_mut_ptr(),
            &mut domain_length,
            &mut kind,
        )
    };
    if found == 0 {
        return sid_text(sid);
    }
    let name = String::from_utf16_lossy(&name[..name_length as usize]);
    let domain = String::from_utf16_lossy(&domain[..domain_length as usize]);
    if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    }
}

/// The text form of a SID, such as `S-1-5-18`.
fn sid_text(sid: PSID) -> String {
    let mut text: *mut u16 = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
        return String::from("unknown");
    }
    let mut length = 0;
    while unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    let result = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    unsafe { LocalFree(text.cast()) };
    result
}

/// The SID of an account name, kept in a buffer of 32-bit words for alignment.
fn account_sid(name: &str) -> Result<Vec<u32>> {
    let wide = wide(OsStr::new(name));
    let mut sid_length = 0u32;
    let mut domain_length = 0u32;
    let mut kind: SID_NAME_USE = 0;
    // The first call fails on purpose and reports the sizes needed.
    unsafe {
        LookupAccountNameW(
            null(),
            wide.as_ptr(),
            null_mut(),
            &mut sid_length,
            null_mut(),
            &mut domain_length,
            &mut kind,
        )
    };
    if sid_length == 0 {
        bail!("account {name} was not found");
    }
    let mut sid = vec![0u32; (sid_length as usize).div_ceil(4)];
    let mut domain = vec![0u16; domain_length as usize];
    let found = unsafe {
        LookupAccountNameW(
            null(),
            wide.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_length,
            domain.as_mut_ptr(),
            &mut domain_length,
            &mut kind,
        )
    };
    if found == 0 {
        bail!("account {name} was not found");
    }
    Ok(sid)
}

/// True for symbolic links and junctions.
fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Words for the common masks; other masks are shown in hexadecimal.
fn rights_name(mask: u32) -> String {
    match mask {
        FULL_CONTROL_MASK => "Full control".to_string(),
        MODIFY_MASK => "Modify".to_string(),
        READ_EXECUTE_MASK => "Read and execute".to_string(),
        READ_MASK => "Read".to_string(),
        WRITE_MASK => "Write".to_string(),
        other => format!("Custom (0x{other:08X})"),
    }
}

/// A zero-terminated UTF-16 string for the Windows API.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::scratch_dir;

    fn owner_account(file: &Path) -> String {
        let security = read_security(file).expect("read security");
        assert!(!security.owner.is_empty());
        security.owner
    }

    #[test]
    fn the_owner_and_entries_of_a_file_can_be_read() {
        let dir = scratch_dir("perm-read");
        let file = dir.join("file.txt");
        fs::write(&file, b"x").expect("write");
        let security = read_security(&file).expect("read security");
        assert!(!security.owner.is_empty());
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn flags_are_set_and_cleared_without_touching_others() {
        let dir = scratch_dir("perm-flags");
        let file = dir.join("flags.txt");
        fs::write(&file, b"x").expect("write");
        edit(
            &file,
            &[Change::Hidden(true), Change::ReadOnly(true)],
            false,
        )
        .expect("edit");
        let attributes = read_attributes(&file).expect("attributes");
        assert!(attributes.hidden && attributes.read_only);
        assert!(!attributes.directory && !attributes.link);
        edit(
            &file,
            &[Change::ReadOnly(false), Change::Hidden(false)],
            false,
        )
        .expect("edit");
        let attributes = read_attributes(&file).expect("attributes");
        assert!(!attributes.hidden && !attributes.read_only);
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn an_allow_entry_is_added_and_removed_again() {
        let dir = scratch_dir("perm-allow");
        let file = dir.join("acl.txt");
        fs::write(&file, b"x").expect("write");
        let owner = owner_account(&file);
        if owner
            .chars()
            .all(|c| c.is_ascii_digit() || c == '-' || c == 'S')
        {
            // The owner has no name to look up here; nothing to test.
            fs::remove_dir_all(&dir).expect("clean up");
            return;
        }
        let allow = Change::Allow {
            trustee: owner.clone(),
            rights: Rights::Read,
        };
        edit(&file, std::slice::from_ref(&allow), false).expect("add allow");
        let security = read_security(&file).expect("read security");
        assert!(
            security
                .entries
                .iter()
                .any(|e| e.kind == AccessKind::Allow && e.mask == READ_MASK && !e.inherited)
        );

        let remove = Change::RemoveAllow { trustee: owner };
        edit(&file, std::slice::from_ref(&remove), false).expect("remove allow");
        let after = read_security(&file).expect("read security");
        assert!(
            !after
                .entries
                .iter()
                .any(|e| e.kind == AccessKind::Allow && e.mask == READ_MASK && !e.inherited)
        );
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn removing_a_missing_entry_is_an_error() {
        let dir = scratch_dir("perm-missing");
        let file = dir.join("none.txt");
        fs::write(&file, b"x").expect("write");
        let owner = owner_account(&file);
        let remove = Change::RemoveAllow { trustee: owner };
        assert!(edit(&file, &[remove], false).is_err());
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_recursive_edit_changes_only_when_asked() {
        let dir = scratch_dir("perm-recursive");
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("inner")).expect("mkdir");
        let child = tree.join("inner").join("child.txt");
        fs::write(&child, b"x").expect("write");

        edit(&tree, &[Change::Hidden(true)], false).expect("edit");
        assert!(read_attributes(&tree).expect("attributes").hidden);
        assert!(!read_attributes(&child).expect("attributes").hidden);

        let report = edit(&tree, &[Change::Hidden(true)], true).expect("recursive edit");
        assert_eq!(report.changed, 3);
        assert!(read_attributes(&child).expect("attributes").hidden);

        edit(&tree, &[Change::Hidden(false)], true).expect("recursive edit");
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_link_is_not_changed() {
        let dir = scratch_dir("perm-link");
        let target = dir.join("target.txt");
        let link = dir.join("link.txt");
        fs::write(&target, b"x").expect("write");
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            fs::remove_dir_all(&dir).expect("clean up");
            return;
        }
        assert!(edit(&link, &[Change::Hidden(true)], false).is_err());
        assert!(!read_attributes(&target).expect("attributes").hidden);
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn no_changes_is_an_error() {
        let dir = scratch_dir("perm-empty");
        let file = dir.join("empty.txt");
        fs::write(&file, b"x").expect("write");
        assert!(edit(&file, &[], false).is_err());
        fs::remove_dir_all(&dir).expect("clean up");
    }
}
