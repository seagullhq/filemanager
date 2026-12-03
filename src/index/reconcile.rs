//! Catches the index up with the disk: after a restart (`reconcile`) and for
//! paths reported by the watcher (`refresh_paths`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use anyhow::Result;

use super::store::Store;
use super::{FileRecord, Options, crawl, extract, to_nanos};

/// Records written per transaction.
const BATCH: usize = 1000;
/// Text held before a write, so a run of large files does not pile up.
const BATCH_BYTES: usize = 16 << 20;

/// Folders waiting to be compared, shared by the workers. Holds paths only.
struct Folders {
    /// Waiting folders, and how many are being worked on.
    state: Mutex<(Vec<PathBuf>, usize)>,
    changed: Condvar,
}

impl Folders {
    /// The next folder, or `None` when all are done or the run is cancelled.
    fn next(&self, cancelled: &AtomicBool, stopped: &AtomicBool) -> Option<PathBuf> {
        let mut state = self.state.lock().ok()?;
        loop {
            if cancelled.load(Ordering::Relaxed) || stopped.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(folder) = state.0.pop() {
                state.1 += 1;
                return Some(folder);
            }
            if state.1 == 0 {
                return None;
            }
            // A timeout, so a cancel is noticed even if nobody notifies.
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(100))
                .ok()?
                .0;
        }
    }

    /// Ends work on one folder and queues its subfolders.
    fn finish(&self, subfolders: Vec<PathBuf>) {
        if let Ok(mut state) = self.state.lock() {
            state.0.extend(subfolders);
            state.1 -= 1;
        }
        self.changed.notify_all();
    }
}

/// What a worker found in part of one folder: new or changed items, vanished
/// paths, and how many items it looked at.
type Found = Result<(Vec<(FileRecord, Option<String>)>, Vec<PathBuf>, u64)>;

/// Brings a complete root up to date after the app was closed. Workers each
/// take one folder at a time, compare its listing with the stored children
/// (through their own read-only connection) and extract text only for new or
/// changed files; this thread writes. Memory stays at a few folders' worth of
/// entries whatever the size of the root.
pub fn reconcile(
    store: &mut Store,
    root: &Path,
    options: Options,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    crate::search::lower_priority();
    let root = dunce::simplified(root).to_path_buf();
    let folders = Folders {
        state: Mutex::new((vec![root], 0)),
        changed: Condvar::new(),
    };
    let (sender, found) = sync_channel::<Found>(super::WORKERS * 2);
    let readers = (0..super::WORKERS)
        .map(|_| store.reader())
        .collect::<Result<Vec<_>>>()?;
    // Set when the writer is gone (it failed), so the workers stop too.
    let stopped = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for reader in readers {
            let (sender, folders) = (sender.clone(), &folders);
            let stopped = &stopped;
            scope.spawn(move || {
                crate::search::lower_priority();
                while let Some(folder) = folders.next(cancelled, stopped) {
                    let (subfolders, sent) = compare(&reader, &folder, options, cancelled, &sender);
                    folders.finish(subfolders);
                    if !sent {
                        stopped.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
        drop(sender);
        // Moved in, so it drops on error and the workers stop sending.
        let found = found;
        let mut upserts = Vec::new();
        let mut removals = Vec::new();
        let (mut bytes, mut done) = (0, 0u64);
        for part in found.iter() {
            let (changed, vanished, seen) = part?;
            done += seen;
            bytes += changed
                .iter()
                .map(|(_, text)| text.as_ref().map_or(0, String::len))
                .sum::<usize>();
            upserts.extend(changed);
            removals.extend(vanished);
            if upserts.len() + removals.len() >= BATCH || bytes >= BATCH_BYTES {
                store.write_batch(&upserts, &removals)?;
                upserts.clear();
                removals.clear();
                bytes = 0;
                progress(done);
            }
        }
        store.write_batch(&upserts, &removals)?;
        progress(done);
        Ok(())
    })
}

/// Compares one folder with its stored children and sends the differences,
/// in parts when much text piles up. Returns the subfolders to compare next,
/// and false when the writer no longer listens.
/// An unreadable folder keeps what the index knew about it.
fn compare(
    reader: &Store,
    folder: &Path,
    options: Options,
    cancelled: &AtomicBool,
    sender: &SyncSender<Found>,
) -> (Vec<PathBuf>, bool) {
    let mut subfolders = Vec::new();
    let Ok(listing) = fs::read_dir(folder) else {
        return (subfolders, true);
    };
    let stored = match reader.children(folder) {
        Ok(stored) => stored,
        Err(error) => {
            sender.send(Err(error)).ok();
            return (subfolders, false);
        }
    };
    let mut stored: HashMap<String, (PathBuf, u64, Option<i64>)> = stored
        .into_iter()
        .map(|(path, size, modified)| {
            (
                path.to_string_lossy().to_lowercase(),
                (path, size, modified),
            )
        })
        .collect();
    let mut changed = Vec::new();
    let (mut bytes, mut seen) = (0, 0u64);
    for entry in listing.flatten() {
        if cancelled.load(Ordering::Relaxed) {
            // A partial listing cannot tell what vanished.
            return (subfolders, true);
        }
        // Does not follow links, like the walks.
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !crawl::wanted(&entry.file_name().to_string_lossy(), &metadata, options) {
            // Left in `stored`, so it is removed if it was indexed before.
            continue;
        }
        let record = FileRecord::from_metadata(&entry.path(), &metadata);
        seen += 1;
        if record.is_dir {
            subfolders.push(record.path.clone());
        }
        let old = stored.remove(&record.path.to_string_lossy().to_lowercase());
        if old.is_some_and(|(_, size, modified)| {
            (size, modified) == (record.size, to_nanos(record.modified))
        }) {
            continue;
        }
        let text = if record.is_dir {
            None
        } else {
            extract::document_text(&record.path, &metadata, options.content_bytes, cancelled)
        };
        bytes += text.as_ref().map_or(0, String::len);
        changed.push((record, text));
        if bytes >= BATCH_BYTES / super::WORKERS {
            if sender
                .send(Ok((std::mem::take(&mut changed), Vec::new(), seen)))
                .is_err()
            {
                return (subfolders, false);
            }
            (bytes, seen) = (0, 0);
        }
    }
    let vanished = stored.into_values().map(|(path, ..)| path).collect();
    let sent = sender.send(Ok((changed, vanished, seen))).is_ok();
    (subfolders, sent)
}

/// Re-checks paths reported by the watcher: existing and wanted ones are
/// upserted with fresh text, the rest removed.
pub fn refresh_paths(
    store: &mut Store,
    paths: &[PathBuf],
    options: Options,
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut upserts = Vec::new();
    let mut removals = Vec::new();
    for path in paths {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let path = dunce::simplified(path).to_path_buf();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                removals.push(path);
                continue;
            }
        };
        let record = FileRecord::from_metadata(&path, &metadata);
        if !crawl::wanted(&record.name, &metadata, options) {
            removals.push(path);
            continue;
        }
        let text = if record.is_dir {
            None
        } else {
            extract::document_text(&path, &metadata, options.content_bytes, cancelled)
        };
        upserts.push((record, text));
    }
    store.write_batch(&upserts, &removals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn options() -> Options {
        Options {
            content_bytes: 1 << 20,
            include_hidden: true,
            include_system: true,
            skip_common: false,
        }
    }

    #[test]
    fn reconcile_follows_disk_changes() -> Result<()> {
        let base = std::env::temp_dir().join(format!("fm-reconcile-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("root");
        fs::create_dir_all(root.join("sub"))?;
        fs::write(root.join("keep.txt"), "alpha")?;
        fs::write(root.join("change.txt"), "beta")?;
        fs::write(root.join("sub").join("gone.txt"), "gamma")?;

        let mut store = Store::open(&base.join("index.db"))?;
        let cancelled = AtomicBool::new(false);
        crawl::crawl(&mut store, &root, options(), &cancelled, &mut |_| {})?;

        fs::write(root.join("change.txt"), "beta changed longer")?;
        fs::write(root.join("new.txt"), "delta")?;
        fs::remove_dir_all(root.join("sub"))?;
        reconcile(&mut store, &root, options(), &cancelled, &mut |_| {})?;

        let mut paths = store.paths_under(&root)?;
        paths.sort();
        let mut expected = vec![
            root.clone(),
            root.join("change.txt"),
            root.join("keep.txt"),
            root.join("new.txt"),
        ];
        expected.sort();
        assert_eq!(paths, expected);
        assert_eq!(
            store.stamp(&root.join("change.txt"))?.map(|s| s.0),
            Some(19)
        );

        let mut texts = Vec::new();
        store.candidates(
            &root,
            Some(&super::super::store::fts_literal("changed")),
            None,
            &mut |record| {
                texts.push(record.name);
                true
            },
        )?;
        assert_eq!(texts, vec!["change.txt".to_string()]);

        fs::remove_file(root.join("new.txt"))?;
        refresh_paths(&mut store, &[root.join("new.txt")], options(), &cancelled)?;
        assert_eq!(store.stamp(&root.join("new.txt"))?, None);

        drop(store);
        let _ = fs::remove_dir_all(&base);
        Ok(())
    }
}
