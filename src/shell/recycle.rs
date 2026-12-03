//! Lists the Recycle Bin and restores items from it without overwriting.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{
    FOF_NO_UI, FOF_RENAMEONCOLLISION, FOFX_EARLYFAILURE, FileOperation, IFileOperation, IShellItem,
    SHCreateItemFromParsingName,
};
use windows::core::PCWSTR;

use super::{Com, shell_path, wide};

/// An item in the Recycle Bin.
#[derive(Clone, Debug)]
pub struct BinItem {
    /// Identifies the item inside the Recycle Bin.
    pub id: OsString,
    /// Where it was before.
    pub original_path: PathBuf,
    /// Seconds since 1970, UTC.
    pub deleted_at: i64,
    pub is_dir: bool,
    /// `None` for folders, and if the size cannot be read.
    // Listed for completeness; the bin panel does not show sizes yet.
    #[cfg_attr(not(test), allow(dead_code))]
    pub size: Option<u64>,
}

/// The outcome for one item that was asked to be restored.
#[derive(Debug)]
pub struct Restored {
    pub item: BinItem,
    pub result: Result<()>,
}

/// The `trash` crate wants a single threaded apartment and panics on a thread
/// that has the other kind, so it gets a new thread.
fn on_new_thread<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T> {
    std::thread::scope(|scope| scope.spawn(work).join())
        .map_err(|_| anyhow!("Cannot access the Recycle Bin"))
}

/// Everything in the Recycle Bin, last deleted first.
pub fn list() -> Result<Vec<BinItem>> {
    let items = on_new_thread(trash::os_limited::list)?.context("Cannot read the Recycle Bin")?;
    let mut items: Vec<BinItem> = items
        .into_iter()
        .map(|item| {
            // On Windows the identifier is the path of the stored item.
            let metadata = Path::new(&item.id).symlink_metadata().ok();
            let is_dir = metadata.as_ref().is_some_and(|data| data.is_dir());
            BinItem {
                original_path: item.original_path(),
                deleted_at: item.time_deleted,
                is_dir,
                size: metadata.filter(|_| !is_dir).map(|data| data.len()),
                id: item.id,
            }
        })
        .collect();
    items.sort_by(|a, b| (b.deleted_at, &a.original_path).cmp(&(a.deleted_at, &b.original_path)));
    Ok(items)
}

/// Puts items back where they were, one by one, and reports each. An item whose
/// place is taken stays in the Recycle Bin. Missing parent folders are created.
pub fn restore(items: Vec<BinItem>) -> Result<Vec<Restored>> {
    on_new_thread(|| {
        let _com = Com::init()?;
        Ok(items
            .into_iter()
            .map(|item| Restored {
                result: restore_one(&item),
                item,
            })
            .collect())
    })?
}

/// Whether something, including a broken link, is at `path`. An error other than
/// "not found" counts as taken.
fn taken(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

fn restore_one(item: &BinItem) -> Result<()> {
    let target = &item.original_path;
    if taken(target) {
        bail!("{} already exists", target.display());
    }
    ensure!(
        taken(Path::new(&item.id)),
        "{} is no longer in the Recycle Bin",
        target.display()
    );
    let parent = target.parent().context("The original folder is unknown")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("Cannot create {}", parent.display()))?;
    move_out(&item.id, target)
}

/// Moves a stored item to `target`. Should something appear there after the check
/// above, the item gets another name and nothing is overwritten. COM must be
/// initialised.
fn move_out(id: &OsString, target: &Path) -> Result<()> {
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        bail!("Cannot restore to {}", target.display());
    };
    let source = wide(id);
    let folder = wide(shell_path(parent)?);
    let name = wide(name);
    let failed = || format!("Cannot restore {}", target.display());
    // SAFETY: the strings are null terminated and outlive the operation.
    unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_ALL).with_context(failed)?;
        operation
            .SetOperationFlags(FOF_NO_UI | FOF_RENAMEONCOLLISION | FOFX_EARLYFAILURE)
            .with_context(failed)?;
        let stored: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(source.as_ptr()), None).with_context(failed)?;
        let folder: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(folder.as_ptr()), None).with_context(failed)?;
        operation
            .MoveItem(&stored, &folder, PCWSTR(name.as_ptr()), None)
            .with_context(failed)?;
        operation.PerformOperations().with_context(failed)?;
        let aborted = operation.GetAnyOperationsAborted().with_context(failed)?;
        ensure!(!aborted.as_bool(), failed());
    }
    // The operation can report success although nothing moved.
    ensure!(!taken(Path::new(id)) && taken(target), failed());
    Ok(())
}

/// These tests put their own temporary items into the Recycle Bin and restore
/// every one of them. Other items are only listed.
#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{BinItem, list, move_out, restore};
    use crate::shell::{Com, TempDir};

    fn trash_item(path: &Path) -> BinItem {
        // The shell reports long names, while the temporary folder may be short.
        // The name of the test folder is unique, so it finds only our item.
        let test_folder = path.parent().unwrap().file_name().unwrap();
        let end = Path::new(test_folder).join(path.file_name().unwrap());
        let owned = path.to_path_buf();
        std::thread::spawn(move || trash::delete(owned).unwrap())
            .join()
            .unwrap();
        list()
            .unwrap()
            .into_iter()
            .find(|item| item.original_path.ends_with(&end))
            .expect("the deleted item is listed")
    }

    #[test]
    fn items_are_listed_and_restored_without_overwriting() {
        let folder = TempDir::new("bin");
        let file = folder.0.join("a.txt");
        std::fs::write(&file, "old").unwrap();
        let item = trash_item(&file);
        assert!(!item.is_dir);
        assert_eq!(item.size, Some(3));

        // The place is taken: the item stays in the bin.
        std::fs::write(&file, "new").unwrap();
        let outcome = restore(vec![item.clone()]).unwrap();
        assert!(outcome[0].result.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert!(Path::new(&item.id).exists());

        // The file and its folder are gone: the folder is made again.
        std::fs::remove_dir_all(&folder.0).unwrap();
        let outcome = restore(vec![item.clone()]).unwrap();
        outcome[0].result.as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");

        // It left the bin.
        std::fs::remove_file(&file).unwrap();
        assert!(restore(vec![item]).unwrap()[0].result.is_err());
        assert!(!file.exists());
    }

    /// What happens if the place is taken between the check and the move.
    #[test]
    fn a_late_collision_renames_instead_of_overwriting() {
        let folder = TempDir::new("late");
        let file = folder.0.join("a.txt");
        let sub = folder.0.join("folder");
        std::fs::write(&file, "old").unwrap();
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("inside"), "old").unwrap();
        let file_item = trash_item(&file);
        let sub_item = trash_item(&sub);
        assert!(sub_item.is_dir);
        std::fs::write(&file, "new").unwrap();
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("inside"), "new").unwrap();

        let com = Com::init().unwrap();
        for item in [&file_item, &sub_item] {
            move_out(&item.id, &item.original_path).unwrap();
        }
        drop(com);

        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(sub.join("inside")).unwrap(), "new");
        // Both old items are next to the new ones.
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 4);
    }
}
