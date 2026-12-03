//! Overwrites the contents of files, then renames and removes them.
//!
//! Limits, stated plainly:
//! - No guarantee. On SSDs, the controller may write new data elsewhere and
//!   keep the old blocks; wear levelling and TRIM do the same. On copy-on-write
//!   file systems (such as ReFS with block cloning, or volumes with snapshots)
//!   an overwrite creates new blocks and the old ones may survive. Shadow
//!   copies, backups, the page file, hibernation files and the Recycle Bin can
//!   also hold copies. Only full-disk encryption with the key destroyed is a
//!   real answer for these cases.
//! - Folder names are removed but not overwritten.
//! - Links (symbolic links and junctions) are refused, drive roots and system
//!   folders are refused, and nothing is touched when a refusal happens.
//! - When a folder is deleted and one entry fails, the entries before it stay
//!   deleted.

use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{Seek, SeekFrom, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

/// The most overwrite passes allowed.
pub const MAX_PASSES: u32 = 9;

/// Size of the buffer that each overwrite pass writes from.
const CHUNK: usize = 64 * 1024;

/// What a secure delete removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub files: u64,
    pub directories: u64,
    /// Bytes written by the overwrite passes, summed over all files.
    pub bytes_overwritten: u64,
}

/// Overwrites each file of `path` with `passes` passes, then removes it. A
/// folder is handled entry by entry, without following links.
///
/// Passes write zeros, then ones, then noise. `passes` must be 1 to `MAX_PASSES`.
/// The refusals come before any change, and the function never follows links.
pub fn secure_delete(path: &Path, passes: u32) -> Result<DeleteReport> {
    if passes == 0 || passes > MAX_PASSES {
        bail!("the number of passes must be between 1 and {MAX_PASSES}");
    }
    let link_check =
        fs::symlink_metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if is_link(&link_check) {
        bail!("{} is a link; secure delete refuses links", path.display());
    }
    let target = fs::canonicalize(path)
        .with_context(|| format!("cannot resolve {}", path.display()))
        .map(strip_verbatim)?;
    refuse_protected(&target)?;

    // Look at every entry before deleting any of them.
    let mut entries = Vec::new();
    for entry in walkdir::WalkDir::new(&target)
        .follow_links(false)
        .contents_first(true)
    {
        let entry = entry.with_context(|| format!("cannot list {}", target.display()))?;
        let metadata = entry.metadata().context("cannot read an entry")?;
        if is_link(&metadata) {
            bail!("{} contains a link; nothing was deleted", target.display());
        }
        entries.push((entry.path().to_path_buf(), metadata.is_dir()));
    }

    let mut report = DeleteReport::default();
    for (entry, is_dir) in entries {
        if is_dir {
            fs::remove_dir(&entry)
                .with_context(|| format!("cannot remove folder {}", entry.display()))?;
            report.directories += 1;
        } else {
            report.bytes_overwritten += overwrite_and_remove(&entry, passes)?;
            report.files += 1;
        }
    }
    Ok(report)
}

/// True for symbolic links and for junctions and other reparse points.
fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Removes the `\\?\` prefix that `canonicalize` adds.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// Refuses drive roots, share roots, the user profile and system folders.
fn refuse_protected(target: &Path) -> Result<()> {
    let has_name = target
        .components()
        .any(|c| matches!(c, Component::Normal(_)));
    if !has_name {
        bail!(
            "{} is a drive or share root; it is refused",
            target.display()
        );
    }
    let target_text = normal_text(&target.to_string_lossy());
    let profile_matches = std::env::var_os("USERPROFILE")
        .is_some_and(|profile| target_text == normal_text(&profile.to_string_lossy()));
    if profile_matches {
        bail!("the user profile folder itself is refused");
    }
    // The Users folder itself is refused, but not the profiles inside it.
    let users = std::env::var_os("SystemDrive")
        .map(|drive| normal_text(&format!("{}\\Users", drive.to_string_lossy())));
    if users.as_deref() == Some(target_text.as_str()) {
        bail!("the Users folder itself is refused");
    }
    for root in system_roots() {
        if target_text == root || target_text.starts_with(&format!("{root}\\")) {
            bail!(
                "{} is inside a system folder; it is refused",
                target.display()
            );
        }
    }
    Ok(())
}

/// Lower case, without a trailing separator, so that comparisons are simple.
fn normal_text(text: &str) -> String {
    text.trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

/// The system folders whose content is never deleted.
fn system_roots() -> Vec<String> {
    let mut roots = Vec::new();
    for name in [
        "SystemRoot",
        "WINDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
    ] {
        if let Some(value) = std::env::var_os(name) {
            roots.push(normal_text(&value.to_string_lossy()));
        }
    }
    roots.retain(|root| !root.is_empty());
    roots
}

/// Overwrites one file and removes it. Returns the bytes written.
fn overwrite_and_remove(path: &Path, passes: u32) -> Result<u64> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    let length = metadata.len();
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        // A read-only file cannot be opened for writing, so clear the flag first.
        // This app runs on Windows only, where the flag is the read-only attribute.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)
            .with_context(|| format!("cannot clear read-only of {}", path.display()))?;
    }

    let mut written = 0u64;
    if length > 0 {
        let mut file = OpenOptions::new()
            .write(true)
            .open(path)
            .with_context(|| format!("cannot open {} for writing", path.display()))?;
        let mut noise = Noise::new();
        let mut buffer = vec![0u8; CHUNK];
        for pass in 0..passes {
            file.seek(SeekFrom::Start(0))?;
            let mut remaining = length;
            while remaining > 0 {
                let size = remaining.min(CHUNK as u64) as usize;
                fill_pattern(&mut buffer[..size], pass, &mut noise);
                file.write_all(&buffer[..size])?;
                remaining -= size as u64;
                written += size as u64;
            }
            file.sync_all()?;
        }
    }

    // Rename first so that the old name does not stay in the folder.
    let folder = path.parent().unwrap_or_else(|| Path::new("."));
    let hidden_name = folder.join(format!(".{:016x}.del", noise_once()));
    let final_path = match fs::rename(path, &hidden_name) {
        Ok(()) => hidden_name,
        Err(_) => path.to_path_buf(),
    };
    fs::remove_file(&final_path).with_context(|| format!("cannot remove {}", path.display()))?;
    Ok(written)
}

/// Zeros for the first pass, ones for the second, noise after that.
fn fill_pattern(buffer: &mut [u8], pass: u32, noise: &mut Noise) {
    match pass {
        0 => buffer.fill(0x00),
        1 => buffer.fill(0xFF),
        _ => noise.fill(buffer),
    }
}

/// A small pseudo-random generator for overwrite noise. It is not a
/// cryptographic generator, and the overwrite does not need one.
struct Noise(u64);

impl Noise {
    fn new() -> Self {
        Noise(noise_once() | 1)
    }

    fn fill(&mut self, buffer: &mut [u8]) {
        for chunk in buffer.chunks_mut(8) {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            let bytes = self.0.to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

/// A 64-bit value from a randomly keyed hasher and the clock.
fn noise_once() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(nanos);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::system::tests::scratch_dir;

    #[test]
    fn a_file_is_overwritten_and_removed() {
        let dir = scratch_dir("secure-file");
        let file = dir.join("secret.txt");
        fs::write(&file, vec![b'A'; 10_000]).expect("write");
        let report = secure_delete(&file, 3).expect("secure delete");
        assert!(!file.exists());
        assert_eq!(report.files, 1);
        assert_eq!(report.bytes_overwritten, 30_000);
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_read_only_file_is_removed() {
        let dir = scratch_dir("secure-readonly");
        let file = dir.join("locked.txt");
        fs::write(&file, b"data").expect("write");
        let mut permissions = fs::metadata(&file).expect("metadata").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).expect("set read-only");
        secure_delete(&file, 1).expect("secure delete");
        assert!(!file.exists());
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_folder_tree_is_removed_entry_by_entry() {
        let dir = scratch_dir("secure-tree");
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("inner")).expect("mkdir");
        fs::write(tree.join("a.txt"), b"one").expect("write");
        fs::write(tree.join("inner").join("b.txt"), b"two").expect("write");
        let report = secure_delete(&tree, 1).expect("secure delete");
        assert!(!tree.exists());
        assert_eq!(report.files, 2);
        assert_eq!(report.directories, 2);
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_link_is_refused_and_its_target_survives() {
        let dir = scratch_dir("secure-link");
        let target = dir.join("target.txt");
        let link = dir.join("link.txt");
        fs::write(&target, b"keep").expect("write");
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            // Creating links needs developer mode or a privilege; skip then.
            fs::remove_dir_all(&dir).expect("clean up");
            return;
        }
        assert!(secure_delete(&link, 1).is_err());
        assert!(target.exists());
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn drive_roots_and_system_folders_are_refused_before_any_change() {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(secure_delete(Path::new(&format!("{drive}\\")), 1).is_err());
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = PathBuf::from(root);
            if root.exists() {
                assert!(secure_delete(&root, 1).is_err());
            }
        }
    }

    #[test]
    fn zero_or_too_many_passes_are_refused() {
        let dir = scratch_dir("secure-passes");
        let file = dir.join("keep.txt");
        fs::write(&file, b"keep").expect("write");
        assert!(secure_delete(&file, 0).is_err());
        assert!(secure_delete(&file, MAX_PASSES + 1).is_err());
        assert!(file.exists());
        fs::remove_dir_all(&dir).expect("clean up");
    }
}
