//! Debounced file system change events for the indexed roots.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// Quiet time after the last event before a batch is delivered.
const QUIET: Duration = Duration::from_millis(500);
/// Longest a batch waits under constant churn.
const MAX_WAIT: Duration = Duration::from_secs(5);

/// What changed under the watched roots.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Paths(Vec<PathBuf>),
    /// Events were lost (overflow / need_rescan); reconcile this root.
    Rescan(PathBuf),
}

/// Watches roots recursively and delivers debounced, deduplicated changes.
pub struct Watcher {
    inner: Option<RecommendedWatcher>,
    roots: Arc<Mutex<Vec<PathBuf>>>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub fn new(sink: impl Fn(Change) + Send + 'static) -> anyhow::Result<Self> {
        let (sender, receiver) = mpsc::channel::<notify::Result<notify::Event>>();
        let inner = notify::recommended_watcher(move |event| {
            sender.send(event).ok();
        })?;
        let roots = Arc::new(Mutex::new(Vec::new()));
        let shared = roots.clone();
        let ignored = super::index_path().parent().map(Path::to_path_buf);
        let thread = std::thread::spawn(move || {
            debounce(receiver, &shared, ignored.as_deref(), &sink);
        });
        Ok(Self {
            inner: Some(inner),
            roots,
            thread: Some(thread),
        })
    }

    pub fn watch(&mut self, root: &Path) -> anyhow::Result<()> {
        if let Some(inner) = &mut self.inner {
            inner.watch(root, RecursiveMode::Recursive)?;
        }
        let mut roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
        if !roots.iter().any(|r| r == root) {
            roots.push(root.to_path_buf());
        }
        Ok(())
    }

    pub fn unwatch(&mut self, root: &Path) -> anyhow::Result<()> {
        self.roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| r != root);
        if let Some(inner) = &mut self.inner {
            inner.unwatch(root)?;
        }
        Ok(())
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Dropping the notify watcher drops the sender, which ends the thread.
        self.inner.take();
        if let Some(thread) = self.thread.take() {
            thread.join().ok();
        }
    }
}

/// Collects events until quiet (or MAX_WAIT), then hands the batch to `sink`.
fn debounce(
    receiver: mpsc::Receiver<notify::Result<notify::Event>>,
    roots: &Mutex<Vec<PathBuf>>,
    ignored: Option<&Path>,
    sink: &dyn Fn(Change),
) {
    let mut batch = Batch::default();
    let mut first = None::<Instant>;
    let mut last = Instant::now();
    loop {
        let received = match first {
            None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(start) => {
                let deadline = (last + QUIET).min(start + MAX_WAIT);
                receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
        };
        match received {
            Ok(event) => {
                let roots = roots.lock().unwrap_or_else(|e| e.into_inner()).clone();
                batch.add(event, &roots, ignored);
                if !batch.is_empty() {
                    last = Instant::now();
                    first.get_or_insert(last);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                batch.drain().into_iter().for_each(sink);
                first = None;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Pending changes, deduplicated.
#[derive(Default)]
struct Batch {
    paths: BTreeSet<PathBuf>,
    rescans: BTreeSet<PathBuf>,
}

impl Batch {
    fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.rescans.is_empty()
    }

    /// Records one notify result. Errors and need_rescan mark the root(s) involved.
    fn add(
        &mut self,
        event: notify::Result<notify::Event>,
        roots: &[PathBuf],
        ignored: Option<&Path>,
    ) {
        let (paths, rescan) = match event {
            Ok(event) if matches!(event.kind, EventKind::Access(_)) && !event.need_rescan() => {
                return;
            }
            Ok(event) => {
                let rescan = event.need_rescan();
                (event.paths, rescan)
            }
            Err(error) => (error.paths, true),
        };
        let paths: Vec<_> = paths
            .into_iter()
            .filter(|p| !ignored.is_some_and(|i| p.starts_with(i)))
            .collect();
        if rescan {
            let hit: Vec<_> = roots
                .iter()
                .filter(|r| paths.iter().any(|p| p.starts_with(r)))
                .cloned()
                .collect();
            self.rescans
                .extend(if hit.is_empty() { roots.to_vec() } else { hit });
        } else {
            self.paths.extend(
                paths
                    .into_iter()
                    .filter(|p| roots.iter().any(|r| p.starts_with(r))),
            );
        }
    }

    /// Changes to deliver: rescans first, then paths not covered by a rescan.
    fn drain(&mut self) -> Vec<Change> {
        let rescans = std::mem::take(&mut self.rescans);
        let paths: Vec<_> = std::mem::take(&mut self.paths)
            .into_iter()
            .filter(|p| !rescans.iter().any(|r| p.starts_with(r)))
            .collect();
        let mut changes: Vec<_> = rescans.into_iter().map(Change::Rescan).collect();
        if !paths.is_empty() {
            changes.push(Change::Paths(paths));
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{Flag, ModifyKind};

    fn modify(path: &str) -> notify::Result<notify::Event> {
        Ok(notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(PathBuf::from(path)))
    }

    #[test]
    fn dedupes_and_filters() {
        let roots = vec![PathBuf::from("/a")];
        let mut batch = Batch::default();
        batch.add(modify("/a/x"), &roots, Some(Path::new("/a/idx")));
        batch.add(modify("/a/x"), &roots, None);
        batch.add(modify("/a/idx/index.db"), &roots, Some(Path::new("/a/idx")));
        batch.add(modify("/b/y"), &roots, None);
        let access = notify::Event::new(EventKind::Access(notify::event::AccessKind::Any))
            .add_path("/a/z".into());
        batch.add(Ok(access), &roots, None);
        assert_eq!(
            batch.drain(),
            vec![Change::Paths(vec![PathBuf::from("/a/x")])]
        );
        assert!(batch.is_empty());
    }

    #[test]
    fn rescan_covers_paths() {
        let roots = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        let mut batch = Batch::default();
        batch.add(modify("/a/x"), &roots, None);
        batch.add(modify("/b/y"), &roots, None);
        let rescan = notify::Event::new(EventKind::Other)
            .add_path("/a".into())
            .set_flag(Flag::Rescan);
        batch.add(Ok(rescan), &roots, None);
        assert_eq!(
            batch.drain(),
            vec![
                Change::Rescan(PathBuf::from("/a")),
                Change::Paths(vec![PathBuf::from("/b/y")])
            ]
        );
    }

    #[test]
    fn error_without_path_rescans_all() {
        let roots = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        let mut batch = Batch::default();
        batch.add(Err(notify::Error::generic("overflow")), &roots, None);
        assert_eq!(batch.drain().len(), 2);
    }
}
