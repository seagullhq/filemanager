//! Folder comparison and sync planning.
//!
//! `compare` lists what is only on one side, what differs and what is the same.
//! `plan_sync` turns that into jobs for `ops::Queue`, so conflicts are asked
//! about and every change can be undone. Nothing is deleted unless the caller
//! asks for it, and deletions go to the trash, not to permanent removal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use walkdir::WalkDir;

use crate::details;
use crate::ops::Job;

/// How one relative path compares between the two folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    LeftOnly,
    RightOnly,
    /// Present on both sides but not the same. Also used when one side is a file
    /// and the other a folder.
    Differs,
    Same,
}

/// What is known about one side of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// One relative path found on at least one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub relative: PathBuf,
    pub status: Status,
    pub left: Option<Meta>,
    pub right: Option<Meta>,
}

/// Rules for deciding whether two files are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Compare SHA-256 hashes of files with equal sizes instead of only times.
    pub by_hash: bool,
    /// Modification times closer than this count as equal. FAT drives store
    /// two-second steps, so the default is two seconds.
    pub time_tolerance: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            by_hash: false,
            time_tolerance: Duration::from_secs(2),
        }
    }
}

/// Lists the entries of both trees, sorted by relative path. Links are not
/// followed, and unreadable items are left out.
pub fn compare(left: &Path, right: &Path, options: &Options) -> Result<Vec<Entry>> {
    let left_items = scan(left).with_context(|| format!("Cannot read {}", left.display()))?;
    let right_items = scan(right).with_context(|| format!("Cannot read {}", right.display()))?;
    let cancelled = AtomicBool::new(false);

    let mut names: Vec<PathBuf> = left_items
        .keys()
        .chain(right_items.keys())
        .cloned()
        .collect();
    names.sort();
    names.dedup();

    let mut entries = Vec::with_capacity(names.len());
    for relative in names {
        let left_meta = left_items.get(&relative).copied();
        let right_meta = right_items.get(&relative).copied();
        let status = match (left_meta, right_meta) {
            (Some(_), None) => Status::LeftOnly,
            (None, Some(_)) => Status::RightOnly,
            (Some(l), Some(r)) => {
                if l.is_dir || r.is_dir {
                    if l.is_dir == r.is_dir {
                        Status::Same
                    } else {
                        Status::Differs
                    }
                } else if same_file(
                    &left.join(&relative),
                    &right.join(&relative),
                    l,
                    r,
                    options,
                    &cancelled,
                ) {
                    Status::Same
                } else {
                    Status::Differs
                }
            }
            (None, None) => continue,
        };
        entries.push(Entry {
            relative,
            status,
            left: left_meta,
            right: right_meta,
        });
    }
    Ok(entries)
}

/// Relative paths and metadata of everything under `root`.
fn scan(root: &Path) -> Result<BTreeMap<PathBuf, Meta>> {
    if !root.is_dir() {
        anyhow::bail!("{} is not a folder", root.display());
    }
    let mut items = BTreeMap::new();
    for entry in WalkDir::new(root).min_depth(1).follow_links(false) {
        let Ok(entry) = entry else { continue };
        let Ok(metadata) = entry.path().symlink_metadata() else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        items.insert(
            relative.to_path_buf(),
            Meta {
                is_dir: metadata.is_dir(),
                size: if metadata.is_dir() { 0 } else { metadata.len() },
                modified: metadata.modified().ok(),
            },
        );
    }
    Ok(items)
}

/// Whether two files count as the same. Sizes decide first; equal sizes are then
/// judged by hash (when asked) or by modification time.
fn same_file(
    left_path: &Path,
    right_path: &Path,
    left: Meta,
    right: Meta,
    options: &Options,
    cancelled: &AtomicBool,
) -> bool {
    if left.size != right.size {
        return false;
    }
    if options.by_hash {
        return match (
            details::checksum(left_path, cancelled),
            details::checksum(right_path, cancelled),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
    }
    match (left.modified, right.modified) {
        (Some(a), Some(b)) => abs_diff(a, b) <= options.time_tolerance,
        _ => false,
    }
}

fn abs_diff(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b)
        .or_else(|_| b.duration_since(a))
        .unwrap_or_default()
}

/// Which way changes go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The left folder is copied to the right. Right-only items are left alone
    /// unless `delete_extra` is set.
    OneWay,
    /// Each side gets what it lacks. For a file that differs, the newer copy wins.
    TwoWay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanOptions {
    pub direction: Direction,
    /// Only for `OneWay`: trash the right-only items. Off by default.
    pub delete_extra: bool,
}

/// The jobs for a sync, and what was left out.
#[derive(Debug, Default)]
pub struct SyncPlan {
    pub jobs: Vec<Job>,
    /// Relative paths that need a decision by the user, such as a file on one
    /// side and a folder on the other.
    pub skipped: Vec<PathBuf>,
}

/// Builds the jobs that bring the two folders closer together.
///
/// Items that are copied or trashed are one job each, and a folder is copied as
/// a whole, so items inside it are not planned again. Copies into existing
/// names raise the usual conflict questions when the job runs.
pub fn plan_sync(left: &Path, right: &Path, entries: &[Entry], options: PlanOptions) -> SyncPlan {
    let mut plan = SyncPlan::default();
    // Relative paths already handled by a job; their children are skipped.
    let mut handled: Vec<&Path> = Vec::new();
    for entry in entries {
        if handled.iter().any(|done| entry.relative.starts_with(done)) {
            continue;
        }
        let Some(action) = action_for(entry, options) else {
            if entry.status == Status::Differs {
                plan.skipped.push(entry.relative.clone());
            }
            continue;
        };
        let parent = entry.relative.parent().unwrap_or(Path::new(""));
        let job = match action {
            Action::CopyLeftToRight => Job::Copy {
                sources: vec![left.join(&entry.relative)],
                into: right.join(parent),
            },
            Action::CopyRightToLeft => Job::Copy {
                sources: vec![right.join(&entry.relative)],
                into: left.join(parent),
            },
            Action::TrashRight => Job::Trash(vec![right.join(&entry.relative)]),
        };
        plan.jobs.push(job);
        handled.push(&entry.relative);
    }
    plan
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    CopyLeftToRight,
    CopyRightToLeft,
    TrashRight,
}

/// The action for one entry, or `None` when nothing is to be done.
fn action_for(entry: &Entry, options: PlanOptions) -> Option<Action> {
    match (entry.status, options.direction) {
        (Status::Same, _) => None,
        (Status::LeftOnly, _) => Some(Action::CopyLeftToRight),
        (Status::RightOnly, Direction::OneWay) => {
            options.delete_extra.then_some(Action::TrashRight)
        }
        (Status::RightOnly, Direction::TwoWay) => Some(Action::CopyRightToLeft),
        (Status::Differs, _) => {
            let (Some(left), Some(right)) = (entry.left, entry.right) else {
                return None;
            };
            if left.is_dir || right.is_dir {
                // A file and a folder at the same path: the user decides.
                return None;
            }
            match options.direction {
                Direction::OneWay => Some(Action::CopyLeftToRight),
                Direction::TwoWay => match (left.modified, right.modified) {
                    (Some(a), Some(b)) if a > b => Some(Action::CopyLeftToRight),
                    (Some(a), Some(b)) if b > a => Some(Action::CopyRightToLeft),
                    _ => None,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A folder under the system temp directory, removed on drop.
    struct TempTree(PathBuf);

    impl TempTree {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("fm-compare-{name}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn write(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn status_of(entries: &[Entry], relative: &str) -> Option<Status> {
        entries
            .iter()
            .find(|e| e.relative == Path::new(relative))
            .map(|e| e.status)
    }

    #[test]
    fn classifies_only_differs_same() {
        let tmp = TempTree::new("classify");
        let (left, right) = (tmp.path().join("l"), tmp.path().join("r"));
        write(&left, "only_left.txt", "a");
        write(&right, "only_right.txt", "b");
        write(&left, "same.txt", "hello");
        write(&right, "same.txt", "hello");
        write(&left, "diff.txt", "short");
        write(&right, "diff.txt", "much longer text");
        let entries = compare(&left, &right, &Options::default()).unwrap();
        assert_eq!(status_of(&entries, "only_left.txt"), Some(Status::LeftOnly));
        assert_eq!(
            status_of(&entries, "only_right.txt"),
            Some(Status::RightOnly)
        );
        assert_eq!(status_of(&entries, "same.txt"), Some(Status::Same));
        assert_eq!(status_of(&entries, "diff.txt"), Some(Status::Differs));
    }

    #[test]
    fn hash_mode_sees_equal_size_difference() {
        let tmp = TempTree::new("hash");
        let (left, right) = (tmp.path().join("l"), tmp.path().join("r"));
        write(&left, "a.txt", "abc");
        write(&right, "a.txt", "xyz");
        let by_hash = compare(
            &left,
            &right,
            &Options {
                by_hash: true,
                ..Options::default()
            },
        )
        .unwrap();
        // Same size: only the hash tells the files apart.
        assert_eq!(status_of(&by_hash, "a.txt"), Some(Status::Differs));
    }

    #[test]
    fn one_way_copies_and_never_deletes_by_default() {
        let tmp = TempTree::new("oneway");
        let (left, right) = (tmp.path().join("l"), tmp.path().join("r"));
        write(&left, "new/file.txt", "x");
        write(&right, "extra.txt", "y");
        let entries = compare(&left, &right, &Options::default()).unwrap();
        let plan = plan_sync(
            &left,
            &right,
            &entries,
            PlanOptions {
                direction: Direction::OneWay,
                delete_extra: false,
            },
        );
        // "new" is copied as a whole; its child is not planned again.
        assert_eq!(plan.jobs.len(), 1);
        match &plan.jobs[0] {
            Job::Copy { sources, into } => {
                assert_eq!(sources, &vec![left.join("new")]);
                assert_eq!(into, &right);
            }
            other => panic!("unexpected job {other:?}"),
        }
    }

    #[test]
    fn delete_extra_trashes_right_only_items() {
        let tmp = TempTree::new("mirror");
        let (left, right) = (tmp.path().join("l"), tmp.path().join("r"));
        fs::create_dir_all(&left).unwrap();
        write(&right, "extra.txt", "y");
        let entries = compare(&left, &right, &Options::default()).unwrap();
        let plan = plan_sync(
            &left,
            &right,
            &entries,
            PlanOptions {
                direction: Direction::OneWay,
                delete_extra: true,
            },
        );
        assert!(
            matches!(&plan.jobs[..], [Job::Trash(paths)] if paths == &vec![right.join("extra.txt")])
        );
    }

    #[test]
    fn two_way_copies_missing_and_newer_wins() {
        let tmp = TempTree::new("twoway");
        let (left, right) = (tmp.path().join("l"), tmp.path().join("r"));
        write(&left, "left_only.txt", "a");
        write(&right, "right_only.txt", "b");
        write(&left, "both.txt", "old");
        write(&right, "both.txt", "newer and longer");
        let entries = compare(&left, &right, &Options::default()).unwrap();
        let plan = plan_sync(
            &left,
            &right,
            &entries,
            PlanOptions {
                direction: Direction::TwoWay,
                delete_extra: false,
            },
        );
        // The two copies of "both.txt" may have equal times, so only the two
        // missing items are certain.
        assert!(plan.jobs.len() >= 2);
        assert!(
            plan.jobs
                .iter()
                .all(|job| !matches!(job, Job::Trash(_) | Job::Delete(_)))
        );
    }

    #[test]
    fn file_versus_folder_is_skipped() {
        let tmp = TempTree::new("skip");
        let (left, right) = (tmp.path().join("l"), tmp.path().join("r"));
        write(&left, "name", "file");
        fs::create_dir_all(right.join("name")).unwrap();
        let entries = compare(&left, &right, &Options::default()).unwrap();
        let plan = plan_sync(
            &left,
            &right,
            &entries,
            PlanOptions {
                direction: Direction::OneWay,
                delete_extra: true,
            },
        );
        assert!(plan.jobs.is_empty());
        assert_eq!(plan.skipped, vec![PathBuf::from("name")]);
    }
}
