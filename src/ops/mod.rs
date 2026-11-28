//! Operations that change the file system. None of them overwrites an existing item.

mod archive;
#[allow(dead_code)]
mod archive_browse;
#[cfg(test)]
mod archive_tests;
mod batch;
mod control;
mod queue;
#[cfg(test)]
mod tests;
mod transfer;

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

#[allow(unused_imports)]
pub use archive::is_archive;
#[allow(unused_imports)]
pub use archive::{ArchiveFormat, compress_as, extract_selected};
#[allow(unused_imports)]
pub use archive_browse::{ArchiveEntry, ArchiveListing, FolderItem, list_archive};
#[allow(unused_imports)]
pub use batch::{RenameRow, RenameRule, plan_renames};
pub use control::Control;
pub use queue::{Event, Job, JobId, Queue};
#[allow(unused_imports)]
pub use transfer::{Answer, Conflict, Decision, ItemInfo, Report, move_exact, remove_tree};

pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." {
        bail!("Enter a valid name");
    }
    let forbidden: &[char] = if cfg!(windows) {
        &['/', '\\', '<', '>', ':', '"', '|', '?', '*']
    } else {
        &['/']
    };
    if name.contains(forbidden) || name.chars().any(char::is_control) {
        bail!("The name contains a character that is not allowed");
    }
    if cfg!(windows) {
        if name.ends_with(['.', ' ']) {
            bail!("A name cannot end with a dot or a space");
        }
        let stem = name.split('.').next().unwrap_or_default().to_uppercase();
        let numbered = |prefix: &str| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
        };
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || numbered("COM")
            || numbered("LPT")
        {
            bail!("\"{name}\" is reserved by Windows");
        }
    }
    Ok(())
}

/// Whether something is at `path`, including a broken link.
pub fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

pub fn create_folder(parent: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let path = parent.join(name);
    fs::create_dir(&path).with_context(|| format!("Cannot create \"{name}\""))?;
    Ok(path)
}

/// Creates an empty file.
pub fn create_file(parent: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let path = parent.join(name);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("Cannot create \"{name}\""))?;
    Ok(path)
}

pub fn rename(source: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    let target = source.with_file_name(name);
    if exists(&target) && !is_case_change(source, &target) {
        bail!("\"{name}\" already exists");
    }
    fs::rename(source, &target).with_context(|| format!("Cannot rename to \"{name}\""))?;
    Ok(target)
}

/// A change of letter case, which points to the same item on Windows.
fn is_case_change(source: &Path, target: &Path) -> bool {
    cfg!(windows)
        && source.to_string_lossy().to_lowercase() == target.to_string_lossy().to_lowercase()
}

/// A path inside `directory` for `source` that is not taken yet.
fn free_target(source: &Path, directory: &Path) -> Result<PathBuf> {
    let name = source.file_name().context("This item has no name")?;
    let first = directory.join(name);
    if !exists(&first) {
        return Ok(first);
    }
    let (stem, extension) = match (source.file_stem(), source.extension()) {
        (Some(stem), Some(extension)) if !source.is_dir() => (stem, Some(extension)),
        _ => (name, None),
    };
    for number in 1.. {
        let mut candidate = stem.to_os_string();
        candidate.push(if number == 1 {
            " - Copy".to_string()
        } else {
            format!(" - Copy ({number})")
        });
        if let Some(extension) = extension {
            candidate.push(".");
            candidate.push(extension);
        }
        let path = directory.join(candidate);
        if !exists(&path) {
            return Ok(path);
        }
    }
    unreachable!("the range of copy numbers is unbounded")
}
