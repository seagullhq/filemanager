//! Copy, move and delete, with conflicts, progress and cancellation.
//! Links are copied, moved and deleted as links; their targets are never followed.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use walkdir::WalkDir;

use super::control::Cancelled;
use super::{Control, exists, free_target, is_case_change};
use crate::undo::{Step, Trash};

const CHUNK: usize = 1024 * 1024;

/// What the user can compare before answering a conflict.
// Conflict details for the dialog, which shows only the target path so far.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct ItemInfo {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl ItemInfo {
    fn read(path: &Path) -> Self {
        let metadata = path.symlink_metadata().ok();
        Self {
            path: path.to_path_buf(),
            is_dir: metadata.as_ref().is_some_and(|m| m.is_dir()),
            size: metadata.as_ref().map_or(0, |m| m.len()),
            modified: metadata.and_then(|m| m.modified().ok()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Conflict {
    // The dialog does not show the source yet.
    #[allow(dead_code)]
    pub source: ItemInfo,
    pub target: ItemInfo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The existing item goes to the trash. Folders are replaced, not merged.
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    pub decision: Decision,
    /// Use the same decision for the remaining conflicts of this job.
    pub apply_to_all: bool,
}

/// The result of a job.
#[derive(Debug, Default)]
pub struct Report {
    /// What changed, in order, so that it can be undone.
    pub steps: Vec<Step>,
    /// New or renamed items.
    pub results: Vec<PathBuf>,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

impl Report {
    /// Records a failure. Returns `false` if the job has to stop.
    pub fn record(&mut self, path: &Path, result: Result<()>) -> bool {
        match result {
            Ok(()) => true,
            Err(error) if error.is::<Cancelled>() => {
                self.cancelled = true;
                false
            }
            Err(error) => {
                self.errors.push(format!("{}: {error:#}", path.display()));
                true
            }
        }
    }
}

/// Asks the user about a conflict. `None` cancels the job.
pub type Resolver<'a> = dyn FnMut(&Conflict) -> Option<Answer> + 'a;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Copy,
    Move,
}

pub struct Transfer<'a> {
    pub kind: Kind,
    pub control: &'a Control,
    pub trash: &'a dyn Trash,
    pub resolve: &'a mut Resolver<'a>,
}

impl Transfer<'_> {
    /// Copies or moves every source into `directory`.
    pub fn run(mut self, sources: &[PathBuf], directory: &Path) -> Report {
        let mut report = Report::default();
        let mut remembered = None;
        for source in sources {
            let result = self
                .control
                .checkpoint()
                .and_then(|()| self.one(source, directory, &mut remembered, &mut report));
            if !report.record(source, result) {
                break;
            }
        }
        report
    }

    fn one(
        &mut self,
        source: &Path,
        directory: &Path,
        remembered: &mut Option<Decision>,
        report: &mut Report,
    ) -> Result<()> {
        let metadata = source.symlink_metadata().context("The item is gone")?;
        let name = source.file_name().context("This item has no name")?;
        let in_place = source.parent() == Some(directory);
        if self.kind == Kind::Move && in_place {
            return Ok(());
        }
        if metadata.is_dir()
            && directory
                .canonicalize()?
                .starts_with(source.canonicalize()?)
        {
            bail!("A folder cannot be placed inside itself");
        }

        let mut target = directory.join(name);
        let mut replace = false;
        if exists(&target) {
            let decision = if in_place || same_item(source, &target) {
                match self.kind {
                    Kind::Copy => Decision::KeepBoth,
                    Kind::Move => return Ok(()),
                }
            } else if let Some(decision) = *remembered {
                decision
            } else {
                let conflict = Conflict {
                    source: ItemInfo::read(source),
                    target: ItemInfo::read(&target),
                };
                let answer = (self.resolve)(&conflict).ok_or(Cancelled)?;
                if answer.apply_to_all {
                    *remembered = Some(answer.decision);
                }
                answer.decision
            };
            match decision {
                Decision::Skip => return Ok(()),
                Decision::KeepBoth => target = free_target(source, directory)?,
                Decision::Replace => replace = true,
            }
        }

        if replace {
            self.replace(source, &target, report)?;
        } else {
            self.place(source, &target)?;
            report.steps.push(self.step(source, &target));
        }
        report.results.push(target);
        Ok(())
    }

    fn step(&self, source: &Path, target: &Path) -> Step {
        match self.kind {
            Kind::Copy => Step::created(target.to_path_buf()),
            Kind::Move => Step::Moved {
                from: source.to_path_buf(),
                to: target.to_path_buf(),
            },
        }
    }

    fn place(&self, source: &Path, target: &Path) -> Result<()> {
        match self.kind {
            Kind::Copy => copy_any(source, target, self.control),
            Kind::Move => move_exact(source, target, self.control),
        }
    }

    /// Builds the new item aside first, so that a failure leaves the old one untouched.
    fn replace(&self, source: &Path, target: &Path, report: &mut Report) -> Result<()> {
        if source.starts_with(target) {
            bail!("Replacing the destination would remove the source");
        }
        let staging = staging_path(target);
        self.place(source, &staging)?;
        let trashed = self.trash.put(target);
        let renamed = match &trashed {
            Ok(_) => fs::rename(&staging, target).map_err(anyhow::Error::from),
            Err(error) => Err(anyhow::anyhow!("{error:#}")),
        };
        match &trashed {
            Ok(Some(token)) => report.steps.push(Step::Trashed(token.clone())),
            Ok(None) => report.errors.push(format!(
                "{}: the replaced item cannot be restored from here",
                target.display()
            )),
            Err(_) => {}
        }
        if let Err(error) = renamed {
            // Put the source back, or discard the copy made above.
            match self.kind {
                Kind::Move => move_exact(&staging, source, &Control::default())
                    .context("Cannot restore the source")?,
                Kind::Copy => remove_tree(&staging, &Control::default())?,
            }
            return Err(error.context("Cannot replace the destination"));
        }
        report.steps.push(self.step(source, target));
        Ok(())
    }
}

fn same_item(a: &Path, b: &Path) -> bool {
    let is_link = |path: &Path| path.symlink_metadata().is_ok_and(|m| m.is_symlink());
    !is_link(a)
        && !is_link(b)
        && matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn staging_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    (0..)
        .map(|number| {
            target.with_file_name(format!(".{name}.partial-{}-{number}", std::process::id()))
        })
        .find(|path| !exists(path))
        .expect("the range of staging numbers is unbounded")
}

/// Moves `source` to exactly `target`, which must be free.
pub fn move_exact(source: &Path, target: &Path, control: &Control) -> Result<()> {
    if exists(target) && !is_case_change(source, target) {
        bail!("{} already exists", target.display());
    }
    match fs::rename(source, target) {
        Ok(()) => Ok(()),
        // Another drive: copy everything, then remove the original.
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            copy_any(source, target, control)?;
            // Not cancellable: stopping here would leave half of the original.
            remove_tree(source, &Control::default())
                .context("Copied, but the original could not be removed completely")
        }
        Err(error) => Err(error).context("Cannot move the item"),
    }
}

/// Copies a file, folder or link to `target`, which must be free.
pub fn copy_any(source: &Path, target: &Path, control: &Control) -> Result<()> {
    for item in WalkDir::new(source) {
        control.checkpoint()?;
        let item = item?;
        if item.file_type().is_file() {
            control.add_total(item.metadata()?.len());
        }
    }
    copy_item(source, target, control)
}

/// On failure, removes only what this call created.
fn copy_item(source: &Path, target: &Path, control: &Control) -> Result<()> {
    control.checkpoint()?;
    let metadata = source.symlink_metadata()?;
    if metadata.is_symlink() {
        return copy_link(source, target);
    }
    if metadata.is_dir() {
        fs::create_dir(target)?;
        let contents = || -> Result<()> {
            for child in fs::read_dir(source)? {
                let child = child?;
                copy_item(&child.path(), &target.join(child.file_name()), control)?;
            }
            // Last, because a read-only folder could not be filled.
            fs::set_permissions(target, metadata.permissions())?;
            Ok(())
        };
        return contents().inspect_err(|_| {
            remove_tree(target, &Control::default()).ok();
        });
    }
    if !metadata.is_file() {
        bail!("Special files cannot be copied: {}", source.display());
    }
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let mut contents = || -> Result<()> {
        let mut buffer = vec![0; CHUNK];
        loop {
            control.checkpoint()?;
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            output.write_all(&buffer[..read])?;
            control.add_done(read as u64);
        }
        if let Ok(modified) = metadata.modified() {
            output.set_modified(modified)?;
        }
        output.set_permissions(metadata.permissions())?;
        Ok(())
    };
    let result = contents();
    drop(output);
    result.inspect_err(|_| {
        fs::remove_file(target).ok();
    })
}

fn copy_link(source: &Path, target: &Path) -> Result<()> {
    let destination = fs::read_link(source)?;
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&destination, target);
    #[cfg(windows)]
    let created = {
        use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
        if source.symlink_metadata()?.file_type().is_symlink_dir() {
            symlink_dir(&destination, target)
        } else {
            symlink_file(&destination, target)
        }
    };
    created.with_context(|| format!("Cannot create the link {}", target.display()))
}

/// Permanently removes an item. Links are removed, never followed.
pub fn remove_tree(path: &Path, control: &Control) -> Result<()> {
    // Reject a missing path early with a clear error.
    path.symlink_metadata()?;
    for item in WalkDir::new(path)
        .follow_root_links(false)
        .contents_first(true)
    {
        control.checkpoint()?;
        let item = item?;
        let kind = item.file_type();
        let removed = if kind.is_dir() {
            fs::remove_dir(item.path())
        } else {
            // Windows removes a link to a folder with `remove_dir`.
            fs::remove_file(item.path()).or_else(|error| {
                if cfg!(windows) && kind.is_symlink() {
                    fs::remove_dir(item.path())
                } else {
                    Err(error)
                }
            })
        };
        removed.with_context(|| format!("Cannot delete {}", item.path().display()))?;
    }
    Ok(())
}
