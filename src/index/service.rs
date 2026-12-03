//! The background thread that owns the writing connection. See `super`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::store::Store;
use super::watch::{self, Change, Watcher};
use super::{Options, RootState, Status, crawl, index_path, reconcile};

/// Handle kept by the UI. Dropping it stops the worker.
pub struct IndexService {
    commands: Sender<Command>,
    status: Arc<Mutex<Status>>,
    /// Interrupts the running job; the worker clears it before each job.
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

enum Command {
    SetRoots(Vec<PathBuf>),
    Rebuild(PathBuf),
    Changes(watch::Change),
    SetOptions(Options),
    Shutdown,
}

/// Work on one root.
#[derive(Clone, PartialEq)]
enum Job {
    /// Crawl when the stored root is incomplete, reconcile otherwise.
    Sync(PathBuf),
    /// Drop everything stored and crawl again.
    Rebuild(PathBuf),
}

impl Job {
    fn root(&self) -> &Path {
        match self {
            Job::Sync(root) | Job::Rebuild(root) => root,
        }
    }
}

impl IndexService {
    /// Spawns the worker, which brings `roots` up to date and then follows changes.
    pub fn start(roots: Vec<PathBuf>, options: Options) -> Self {
        let (commands, receiver) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let thread = {
            let (status, cancelled, sender) = (status.clone(), cancelled.clone(), commands.clone());
            std::thread::Builder::new()
                .name("index".into())
                .spawn(move || {
                    crate::search::lower_priority();
                    run(roots, options, receiver, sender, &status, &cancelled);
                })
                .ok()
        };
        Self {
            commands,
            status,
            cancelled,
            thread,
        }
    }

    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        self.interrupt(Command::SetRoots(roots));
    }

    pub fn set_options(&self, options: Options) {
        self.interrupt(Command::SetOptions(options));
    }

    pub fn rebuild(&self, root: PathBuf) {
        self.interrupt(Command::Rebuild(root));
    }

    pub fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    /// Roots fully indexed and watched (state Ready).
    pub fn ready_roots(&self) -> Vec<PathBuf> {
        lock(&self.status)
            .roots
            .iter()
            .filter(|(_, state)| *state == RootState::Ready)
            .map(|(root, _)| root.clone())
            .collect()
    }

    /// Stops the running job so the worker sees `command` soon.
    fn interrupt(&self, command: Command) {
        self.cancelled.store(true, Ordering::Relaxed);
        let _ = self.commands.send(command);
    }
}

impl Drop for IndexService {
    fn drop(&mut self) {
        self.interrupt(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(status: &Mutex<Status>) -> std::sync::MutexGuard<'_, Status> {
    status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn set_state(status: &Mutex<Status>, root: &Path, state: RootState) {
    let mut status = lock(status);
    match status.roots.iter_mut().find(|(r, _)| r == root) {
        Some(entry) => entry.1 = state,
        None => status.roots.push((root.to_path_buf(), state)),
    }
}

/// Worker state, owned by the index thread.
struct Worker<'a> {
    store: Store,
    watcher: Option<Watcher>,
    roots: Vec<PathBuf>,
    options: Options,
    jobs: VecDeque<Job>,
    /// Watcher changes held back while a job runs.
    changes: Vec<Change>,
    status: &'a Mutex<Status>,
    cancelled: &'a AtomicBool,
}

fn run(
    roots: Vec<PathBuf>,
    options: Options,
    receiver: Receiver<Command>,
    sender: Sender<Command>,
    status: &Mutex<Status>,
    cancelled: &AtomicBool,
) {
    let store = match Store::open(&index_path()) {
        Ok(store) => store,
        Err(error) => {
            for root in &roots {
                set_state(status, root, RootState::Failed(format!("{error:#}")));
            }
            return;
        }
    };
    let watcher = Watcher::new(move |change| {
        let _ = sender.send(Command::Changes(change));
    })
    .ok();
    let mut worker = Worker {
        store,
        watcher,
        roots: Vec::new(),
        options,
        jobs: VecDeque::new(),
        changes: Vec::new(),
        status,
        cancelled,
    };
    worker.forget_dropped_roots(&roots);
    worker.set_roots(roots);

    loop {
        // Take every queued command; wait for one only when idle.
        let idle = worker.jobs.is_empty() && worker.changes.is_empty();
        let mut next = if idle {
            match receiver.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            }
        } else {
            receiver.try_recv().ok()
        };
        while let Some(command) = next {
            match command {
                Command::Shutdown => return,
                Command::SetRoots(roots) => worker.set_roots(roots),
                Command::Rebuild(root) => {
                    if worker.roots.contains(&root) {
                        worker.jobs.retain(|job| job.root() != root);
                        worker.jobs.push_back(Job::Rebuild(root));
                    }
                }
                Command::SetOptions(options) => {
                    worker.options = options;
                    for root in worker.roots.clone() {
                        worker.queue(Job::Sync(root));
                    }
                }
                Command::Changes(change) => worker.changes.push(change),
            }
            next = receiver.try_recv().ok();
        }
        lock(status).pending = worker.pending();

        if let Some(job) = worker.jobs.pop_front() {
            cancelled.store(false, Ordering::Relaxed);
            worker.run_job(job);
        } else if !worker.changes.is_empty() {
            cancelled.store(false, Ordering::Relaxed);
            worker.apply_changes();
        }
    }
}

impl Worker<'_> {
    /// Removes stored roots that are no longer wanted (left from an earlier run).
    fn forget_dropped_roots(&mut self, roots: &[PathBuf]) {
        if let Ok(stored) = self.store.roots() {
            for (root, _) in stored {
                if !roots.contains(&root) {
                    let _ = self.store.remove_root(&root);
                }
            }
        }
    }

    fn set_roots(&mut self, roots: Vec<PathBuf>) {
        for old in std::mem::take(&mut self.roots) {
            if roots.contains(&old) {
                continue;
            }
            self.jobs.retain(|job| job.root() != old);
            if let Some(watcher) = &mut self.watcher {
                let _ = watcher.unwatch(&old);
            }
            let _ = self.store.remove_root(&old);
            lock(self.status).roots.retain(|(root, _)| *root != old);
        }
        let known: Vec<PathBuf> = lock(self.status)
            .roots
            .iter()
            .map(|(r, _)| r.clone())
            .collect();
        for root in &roots {
            if !known.contains(root) {
                // Watch first so changes made during the walk are not lost.
                if let Some(watcher) = &mut self.watcher {
                    let _ = watcher.watch(root);
                }
                set_state(self.status, root, RootState::Reconciling { done: 0 });
            }
        }
        self.roots = roots;
        // New roots, and any whose job was interrupted.
        let not_ready: Vec<PathBuf> = lock(self.status)
            .roots
            .iter()
            .filter(|(_, state)| !matches!(state, RootState::Ready | RootState::Failed(_)))
            .map(|(root, _)| root.clone())
            .collect();
        for root in not_ready {
            self.queue(Job::Sync(root));
        }
    }

    fn queue(&mut self, job: Job) {
        if !self.jobs.iter().any(|queued| queued.root() == job.root()) {
            self.jobs.push_back(job);
        }
    }

    fn pending(&self) -> usize {
        self.changes
            .iter()
            .map(|change| match change {
                Change::Paths(paths) => paths.len(),
                Change::Rescan(_) => 1,
            })
            .sum()
    }

    fn run_job(&mut self, job: Job) {
        let root = job.root().to_path_buf();
        let complete = match &job {
            Job::Rebuild(_) => {
                if let Err(error) = self.store.remove_root(&root) {
                    set_state(self.status, &root, RootState::Failed(format!("{error:#}")));
                    return;
                }
                false
            }
            Job::Sync(_) => self
                .store
                .roots()
                .ok()
                .and_then(|roots| roots.into_iter().find(|(r, _)| *r == root))
                .is_some_and(|(_, complete)| complete),
        };
        let status = self.status;
        let result = if complete {
            set_state(status, &root, RootState::Reconciling { done: 0 });
            let mut progress = |done| set_state(status, &root, RootState::Reconciling { done });
            reconcile::reconcile(
                &mut self.store,
                &root,
                self.options,
                self.cancelled,
                &mut progress,
            )
        } else {
            set_state(status, &root, RootState::Crawling { done: 0 });
            let mut progress = |done| set_state(status, &root, RootState::Crawling { done });
            crawl::crawl(
                &mut self.store,
                &root,
                self.options,
                self.cancelled,
                &mut progress,
            )
        };
        if self.cancelled.load(Ordering::Relaxed) {
            // Interrupted: stays not Ready; requeued unless the root was dropped.
            self.jobs.push_front(job);
            return;
        }
        // A walk leaves many small segments; merging them makes queries fast and
        // the file small. Not fatal: the index works unmerged.
        if result.is_ok() {
            self.store.optimize().ok();
        }
        let state = match result {
            Ok(()) => RootState::Ready,
            Err(error) => RootState::Failed(format!("{error:#}")),
        };
        set_state(status, &root, state);
    }

    fn apply_changes(&mut self) {
        let mut paths = Vec::new();
        for change in std::mem::take(&mut self.changes) {
            match change {
                Change::Paths(changed) => paths.extend(changed),
                Change::Rescan(root) => {
                    let roots: Vec<PathBuf> = if self.roots.contains(&root) {
                        vec![root]
                    } else {
                        self.roots
                            .iter()
                            .filter(|r| root.starts_with(r))
                            .cloned()
                            .collect()
                    };
                    for root in roots {
                        self.queue(Job::Sync(root));
                    }
                }
            }
        }
        paths.sort();
        paths.dedup();
        paths.retain(|path| self.roots.iter().any(|root| path.starts_with(root)));
        if paths.is_empty() {
            return;
        }
        let _ = reconcile::refresh_paths(&mut self.store, &paths, self.options, self.cancelled);
        if self.cancelled.load(Ordering::Relaxed) {
            // Interrupted: retry after the new command instead of losing them.
            self.changes.push(Change::Paths(paths));
        }
    }
}
