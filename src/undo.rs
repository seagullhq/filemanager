//! Application level undo journal, and the access to the trash that it relies on.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

use crate::ops::{Control, Report, exists, move_exact};

/// Identifies one item in the trash.
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    /// Where the item was before.
    pub path: PathBuf,
    pub id: OsString,
    pub deleted_at: i64,
}

pub trait Trash: Send {
    /// Moves an item to the trash. `None` means that it cannot be restored from here.
    fn put(&self, path: &Path) -> Result<Option<Token>>;
    /// Puts an item back, without overwriting anything.
    fn restore(&self, token: &Token) -> Result<()>;
}

/// Only local fixed drives are sure to have a Recycle Bin.
#[cfg(windows)]
pub(crate) fn has_recycle_bin(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_FIXED: u32 = 3;
    let Some(root) = path.ancestors().last() else {
        return false;
    };
    // The root of a drive has to end with a separator.
    let mut wide: Vec<u16> = root.as_os_str().encode_wide().collect();
    if wide.last() != Some(&u16::from(b'\\')) {
        wide.push(u16::from(b'\\'));
    }
    wide.push(0);
    // SAFETY: `wide` is a null terminated string that outlives the call.
    unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn has_recycle_bin(_: &Path) -> bool {
    true
}

/// The trash of the operating system.
pub struct SystemTrash;

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
impl Trash for SystemTrash {
    fn put(&self, path: &Path) -> Result<Option<Token>> {
        // Windows would delete the item for good, without saying so.
        if !has_recycle_bin(path) {
            bail!("This drive has no Recycle Bin. Use Delete permanently (Shift+Delete)");
        }
        // Older items with the same path must not be mistaken for this one.
        let started = jiff::Timestamp::now().as_second() - 2;
        trash::delete(path).context("Cannot move to the trash")?;
        let normalize = |path: &Path| {
            let text = path.to_string_lossy().into_owned();
            if cfg!(windows) {
                text.to_lowercase()
            } else {
                text
            }
        };
        let wanted = normalize(path);
        // The item is already in the trash, so a failed lookup only disables undo.
        let item = trash::os_limited::list().ok().and_then(|items| {
            items
                .into_iter()
                .filter(|item| {
                    item.time_deleted >= started && normalize(&item.original_path()) == wanted
                })
                .max_by_key(|item| item.time_deleted)
        });
        Ok(item.map(|item| Token {
            path: path.to_path_buf(),
            id: item.id,
            deleted_at: item.time_deleted,
        }))
    }

    fn restore(&self, token: &Token) -> Result<()> {
        if exists(&token.path) {
            bail!("{} already exists", token.path.display());
        }
        let item = trash::os_limited::list()?
            .into_iter()
            .find(|item| item.id == token.id)
            .context("The item is no longer in the trash")?;
        trash::os_limited::restore_all([item]).context("Cannot restore from the trash")
    }
}

/// Asks Finder to trash the item, which is what makes "Put Back" work, and
/// prints where it went. The path is an argument, never part of the script.
#[cfg(target_os = "macos")]
const FINDER_SCRIPT: &str = r#"on run argv
    set source to POSIX file (item 1 of argv)
    tell application "Finder"
        set trashed to delete source
        return POSIX path of (trashed as alias)
    end tell
end run"#;

/// Finder is only asked about items it handles the same way as the system does:
/// not links, which it may follow, and not other volumes, where it may delete
/// for good if there is no trash.
#[cfg(target_os = "macos")]
fn suits_finder(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let home = dirs::home_dir().and_then(|home| home.metadata().ok());
    match (path.symlink_metadata(), home) {
        (Ok(item), Some(home)) => !item.is_symlink() && item.dev() == home.dev(),
        _ => false,
    }
}

/// `None` if the item is still there, for example because the user did not allow
/// this application to control Finder.
#[cfg(target_os = "macos")]
fn trash_with_finder(path: &Path) -> Option<Option<PathBuf>> {
    use std::os::unix::ffi::OsStringExt;

    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", FINDER_SCRIPT])
        .arg(path)
        .output();
    if exists(path) {
        return None;
    }
    let went = output.ok().filter(|output| output.status.success());
    Some(went.and_then(|output| {
        let mut bytes = output.stdout;
        // The line ends the output, and folders end with a separator.
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.len() > 1 && bytes.last() == Some(&b'/') {
            bytes.pop();
        }
        let went = PathBuf::from(OsString::from_vec(bytes));
        exists(&went).then_some(went)
    }))
}

/// Trashes without Finder. Items may then lack "Put Back".
#[cfg(target_os = "macos")]
fn trash_with_system(path: &Path) -> Result<Option<PathBuf>> {
    use objc2_foundation::{NSFileManager, NSURL};

    let url = NSURL::from_file_path(path)
        .with_context(|| format!("Cannot move {} to the trash", path.display()))?;
    let mut trashed = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut trashed))
        .map_err(|error| {
            anyhow::anyhow!("Cannot move to the trash: {}", error.localizedDescription())
        })?;
    Ok(trashed.and_then(|url| url.to_file_path()))
}

/// Both ways say where each item went, which is all that restoring needs.
#[cfg(target_os = "macos")]
impl Trash for SystemTrash {
    fn put(&self, path: &Path) -> Result<Option<Token>> {
        let went = match suits_finder(path)
            .then(|| trash_with_finder(path))
            .flatten()
        {
            Some(went) => went,
            None => trash_with_system(path)?,
        };
        // The item is already in the trash, so a missing answer only disables undo.
        Ok(went.map(|id| Token {
            path: path.to_path_buf(),
            id: id.into_os_string(),
            deleted_at: jiff::Timestamp::now().as_second(),
        }))
    }

    fn restore(&self, token: &Token) -> Result<()> {
        if exists(&token.path) {
            bail!("{} already exists", token.path.display());
        }
        let trashed = Path::new(&token.id);
        if !exists(trashed) {
            bail!("The item is no longer in the trash");
        }
        move_exact(trashed, &token.path, &Control::default())
            .context("Cannot restore from the trash")
    }
}

/// Recognises an item, so that undo does not remove a different one that took
/// its place.
#[derive(Clone, Debug, PartialEq)]
pub struct Stamp {
    is_dir: bool,
    created: Option<SystemTime>,
    /// Length and modification time of a file. A folder changes with its contents.
    contents: Option<(u64, Option<SystemTime>)>,
}

impl Stamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = path.symlink_metadata().ok()?;
        Some(Self {
            is_dir: metadata.is_dir(),
            created: metadata.created().ok(),
            contents: (!metadata.is_dir()).then(|| (metadata.len(), metadata.modified().ok())),
        })
    }
}

/// One reversible change.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Created(PathBuf, Option<Stamp>),
    Moved { from: PathBuf, to: PathBuf },
    Trashed(Token),
}

impl Step {
    pub fn created(path: PathBuf) -> Self {
        let stamp = Stamp::read(&path);
        Step::Created(path, stamp)
    }

    /// Whether the created item is gone or is not the one that was created.
    fn is_stale(&self) -> bool {
        matches!(self, Step::Created(path, stamp) if Stamp::read(path) != *stamp)
    }

    /// Reverts the change. Returns the step that reverts the reversal, if there is one.
    fn invert(&self, trash: &dyn Trash, control: &Control) -> Result<Option<Step>> {
        match self {
            // Trash instead of delete: the item may have been edited since.
            Step::Created(path, _) => Ok(trash.put(path)?.map(Step::Trashed)),
            Step::Moved { from, to } => {
                move_exact(to, from, control)?;
                Ok(Some(Step::Moved {
                    from: to.clone(),
                    to: from.clone(),
                }))
            }
            Step::Trashed(token) => {
                trash.restore(token)?;
                Ok(Some(Step::created(token.path.clone())))
            }
        }
    }

    /// The item that exists after reverting.
    fn restored_path(&self) -> Option<&Path> {
        match self {
            Step::Created(..) => None,
            Step::Moved { from, .. } => Some(from),
            Step::Trashed(token) => Some(&token.path),
        }
    }
}

/// The steps of each job, newest last.
#[derive(Default)]
pub struct Journal {
    undo: Vec<Vec<Step>>,
    redo: Vec<Vec<Step>>,
}

impl Journal {
    /// Adds a new change, which makes the undone changes unreachable.
    pub fn record(&mut self, steps: Vec<Step>) {
        if !steps.is_empty() {
            self.undo.push(steps);
            self.redo.clear();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, trash: &dyn Trash, control: &Control) -> Report {
        revert(&mut self.undo, &mut self.redo, trash, control)
    }

    pub fn redo(&mut self, trash: &dyn Trash, control: &Control) -> Report {
        revert(&mut self.redo, &mut self.undo, trash, control)
    }
}

/// Reverts the newest entry of `from`. After a failure, the steps that are left
/// stay in `from` and the reverted ones move to `to`.
fn revert(
    from: &mut Vec<Vec<Step>>,
    to: &mut Vec<Vec<Step>>,
    trash: &dyn Trash,
    control: &Control,
) -> Report {
    let mut report = Report::default();
    let Some(mut steps) = from.pop() else {
        return report;
    };
    let mut inverted = Vec::new();
    while let Some(step) = steps.last() {
        if let Step::Created(path, _) = step
            && step.is_stale()
        {
            // Dropped for good: it can never be reverted safely.
            let reason = anyhow::anyhow!("It changed or was replaced since, so it was left alone");
            report.record(path, Err(reason));
            steps.pop();
            continue;
        }
        let result = control
            .checkpoint()
            .and_then(|()| step.invert(trash, control));
        match result {
            Ok(inverse) => {
                report
                    .results
                    .extend(step.restored_path().map(Path::to_path_buf));
                inverted.extend(inverse);
                steps.pop();
            }
            Err(error) => {
                let path = match step {
                    Step::Created(path, _) => path,
                    Step::Moved { to, .. } => to,
                    Step::Trashed(token) => &token.path,
                };
                report.record(path, Err(error));
                break;
            }
        }
    }
    // A later step may have removed an item that an earlier one restored.
    report.results.retain(|path| exists(path));
    if !steps.is_empty() {
        from.push(steps);
    }
    if !inverted.is_empty() {
        to.push(inverted);
    }
    report
}

#[cfg(test)]
pub mod testing {
    use std::cell::Cell;
    use std::fs;

    use super::*;

    /// A trash inside a test folder, so tests leave the system trash alone.
    pub struct FolderTrash {
        folder: PathBuf,
        count: Cell<i64>,
    }

    impl FolderTrash {
        pub fn new(folder: PathBuf) -> Self {
            fs::create_dir_all(&folder).unwrap();
            Self {
                folder,
                count: Cell::new(0),
            }
        }
    }

    impl Trash for FolderTrash {
        fn put(&self, path: &Path) -> Result<Option<Token>> {
            self.count.set(self.count.get() + 1);
            let id = self.folder.join(self.count.get().to_string());
            fs::rename(path, &id)?;
            Ok(Some(Token {
                path: path.to_path_buf(),
                id: id.into(),
                deleted_at: self.count.get(),
            }))
        }

        fn restore(&self, token: &Token) -> Result<()> {
            if exists(&token.path) {
                bail!("{} already exists", token.path.display());
            }
            fs::rename(&token.id, &token.path)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn network_paths_have_no_recycle_bin() {
        assert!(has_recycle_bin(&std::env::temp_dir()));
        assert!(!has_recycle_bin(Path::new(r"\\server\share\file")));
    }

    /// Uses the real trash, so it only runs on request: `cargo test -- --ignored`.
    #[test]
    #[ignore = "writes to the system trash"]
    fn system_trash_round_trip() {
        let file = std::env::temp_dir().join(format!("filemanager-trash-{}", std::process::id()));
        std::fs::write(&file, "trash me").unwrap();
        let token = SystemTrash.put(&file).unwrap().expect("restorable");
        assert!(!file.exists());
        SystemTrash.restore(&token).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "trash me");
        std::fs::remove_file(file).unwrap();
    }
}
