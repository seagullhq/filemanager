//! File operations stored as JSON, so that an elevated copy of this program can
//! run them. The job file lists the operations in order. The run stops at the
//! first error.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::logging::{self, Level};

/// A list of operations to perform in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub ops: Vec<Op>,
}

/// One file operation. Existing targets are never overwritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Op {
    /// Copies a file or folder tree to a new path.
    Copy { from: PathBuf, to: PathBuf },
    /// Moves a file or folder tree to a new path.
    Move { from: PathBuf, to: PathBuf },
    /// Deletes a file or folder tree.
    Delete { path: PathBuf },
}

/// Writes `job` to `path` as JSON.
pub fn write(job: &Job, path: &Path) -> Result<()> {
    let text = serde_json::to_string_pretty(job).context("cannot encode the job")?;
    fs::write(path, text).with_context(|| format!("cannot write the job file {}", path.display()))
}

/// Reads the JSON job file at `path` and performs its operations in order.
/// Stops at the first error and returns it.
pub fn run(path: &Path) -> Result<()> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("cannot read the job file {}", path.display()))?;
    let job: Job = serde_json::from_str(&text)
        .with_context(|| format!("invalid job file {}", path.display()))?;
    for (index, op) in job.ops.iter().enumerate() {
        apply(op).with_context(|| format!("operation {} failed", index + 1))?;
    }
    Ok(())
}

/// Like `run`, and writes the error to the app log when the job fails.
/// The error is still returned.
pub fn run_and_log(path: &Path) -> Result<()> {
    let result = run(path);
    if let Err(error) = &result {
        let message = format!("elevated job {} failed: {error:#}", path.display());
        // A logging failure must not hide the job's own error.
        let _ = logging::log(Level::Error, &message);
    }
    result
}

fn apply(op: &Op) -> Result<()> {
    match op {
        Op::Copy { from, to } => {
            ensure_free(to)?;
            copy_tree(from, to)
        }
        Op::Move { from, to } => {
            ensure_free(to)?;
            ensure_exists(from)?;
            if fs::rename(from, to).is_ok() {
                return Ok(());
            }
            // Rename fails across drives: copy, then remove the original.
            copy_tree(from, to)?;
            remove_tree(from)
        }
        Op::Delete { path } => {
            ensure_exists(path)?;
            remove_tree(path)
        }
    }
}

fn ensure_exists(path: &Path) -> Result<()> {
    path.symlink_metadata()
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(())
}

fn ensure_free(path: &Path) -> Result<()> {
    if path.symlink_metadata().is_ok() {
        bail!("{} already exists", path.display());
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let metadata = from
        .symlink_metadata()
        .with_context(|| format!("cannot read {}", from.display()))?;
    if metadata.is_dir() {
        fs::create_dir(to).with_context(|| format!("cannot create {}", to.display()))?;
        for entry in
            fs::read_dir(from).with_context(|| format!("cannot read folder {}", from.display()))?
        {
            let entry = entry.with_context(|| format!("cannot read folder {}", from.display()))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to)
            .map(|_| ())
            .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))
    }
}

fn remove_tree(path: &Path) -> Result<()> {
    let metadata = path
        .symlink_metadata()
        .with_context(|| format!("cannot read {}", path.display()))?;
    let removed = if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    removed.with_context(|| format!("cannot delete {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::scratch_dir;

    #[test]
    fn job_round_trips_through_json() {
        let dir = scratch_dir("job-round-trip");
        let file = dir.join("job.json");
        let job = Job {
            ops: vec![
                Op::Copy {
                    from: PathBuf::from(r"C:\a b\one.txt"),
                    to: PathBuf::from(r"C:\c\one.txt"),
                },
                Op::Move {
                    from: PathBuf::from(r"C:\x"),
                    to: PathBuf::from(r"C:\y"),
                },
                Op::Delete {
                    path: PathBuf::from(r"C:\z"),
                },
            ],
        };
        write(&job, &file).expect("write");
        let text = fs::read_to_string(&file).expect("read");
        assert!(text.contains("\"op\": \"copy\""));
        let back: Job = serde_json::from_str(&text).expect("parse");
        assert_eq!(back, job);
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn copy_move_and_delete_run_in_order() {
        let dir = scratch_dir("job-run");
        fs::write(dir.join("a.txt"), "alpha").expect("write a");
        fs::write(dir.join("moving.txt"), "beta").expect("write moving");
        fs::write(dir.join("gone.txt"), "gone").expect("write gone");
        fs::create_dir(dir.join("sub")).expect("mkdir");
        fs::write(dir.join("sub").join("inner.txt"), "inner").expect("write inner");

        let job = Job {
            ops: vec![
                Op::Copy {
                    from: dir.join("a.txt"),
                    to: dir.join("copy.txt"),
                },
                Op::Copy {
                    from: dir.join("sub"),
                    to: dir.join("sub_copy"),
                },
                Op::Move {
                    from: dir.join("moving.txt"),
                    to: dir.join("moved.txt"),
                },
                Op::Delete {
                    path: dir.join("gone.txt"),
                },
            ],
        };
        let file = dir.join("job.json");
        write(&job, &file).expect("write job");
        run(&file).expect("run");

        assert_eq!(fs::read_to_string(dir.join("a.txt")).expect("a"), "alpha");
        assert_eq!(
            fs::read_to_string(dir.join("copy.txt")).expect("copy"),
            "alpha"
        );
        assert_eq!(
            fs::read_to_string(dir.join("sub_copy").join("inner.txt")).expect("inner"),
            "inner"
        );
        assert!(!dir.join("moving.txt").exists());
        assert_eq!(
            fs::read_to_string(dir.join("moved.txt")).expect("moved"),
            "beta"
        );
        assert!(!dir.join("gone.txt").exists());
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn missing_source_is_an_error_and_stops_the_run() {
        let dir = scratch_dir("job-missing");
        let job = Job {
            ops: vec![
                Op::Copy {
                    from: dir.join("missing.txt"),
                    to: dir.join("out.txt"),
                },
                Op::Delete {
                    path: dir.join("never.txt"),
                },
            ],
        };
        let file = dir.join("job.json");
        write(&job, &file).expect("write job");
        fs::write(dir.join("never.txt"), "keep").expect("write");

        let error = run(&file).expect_err("missing source must fail");
        assert!(format!("{error:#}").contains("missing.txt"));
        assert!(!dir.join("out.txt").exists());
        assert!(dir.join("never.txt").exists());
        assert!(run_and_log(&file).is_err());
        fs::remove_dir_all(&dir).expect("clean up");
    }
}
