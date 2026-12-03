//! Work behind the search results and the details pane.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use futures::channel::mpsc::{Receiver, channel};
use futures::{SinkExt, StreamExt};
use windows_reactor::ComponentContext;

use super::{FileManager, Message};
use crate::details::{self, Details};
use crate::fs;
use crate::search::{self, Hit, Limits, Query};

/// Dropping this cancels the search.
pub struct Search {
    pub text: String,
    pub running: bool,
    /// The first matching line of each result, when the query looks at content.
    pub snippets: HashMap<PathBuf, (u64, String)>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// What the pane was loaded for; a change means loading again.
#[derive(Clone, PartialEq)]
pub struct PaneKey {
    pub path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    lines: usize,
}

/// Dropping this cancels the work still running for it.
pub struct Pane {
    pub key: PaneKey,
    pub details: Option<Result<Details, String>>,
    pub folder_size: Option<(u64, u64)>,
    pub checksum: Option<String>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub type Batches = Receiver<Vec<Hit>>;

/// Waits for the next results off the UI thread.
fn next_batch(generation: u64, mut batches: Batches, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| {
        let batch = futures::executor::block_on(batches.next());
        Message::Found(generation, batch.map(|batch| (batch, batches)))
    });
}

impl FileManager {
    /// Searches the current folder and everything below it.
    /// Saves the search box text under `name`. Errors show in the status line.
    pub(super) fn save_search(&mut self, name: &str) {
        let text = self.filter.clone();
        let name = name.to_string();
        let mut result = Ok(());
        self.store.update(|settings| {
            result = settings.saved_searches.add(&name, &text);
        });
        match result {
            Ok(()) => self.error = Some(format!("Saved search \"{name}\"")),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// Runs a saved search: its text replaces the search box text.
    pub(super) fn start_saved_search(&mut self, name: &str, context: &ComponentContext<Self>) {
        let saved = &self.store.get().saved_searches;
        let Some(text) = saved.find(name).map(|item| item.text.clone()) else {
            self.error = Some(format!("No saved search named \"{name}\""));
            return;
        };
        self.filter = text;
        self.start_search(context);
    }

    pub(super) fn start_search(&mut self, context: &ComponentContext<Self>) {
        let text = self.filter.clone();
        let query = match Query::parse(&text) {
            Ok(query) => query,
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        let settings = self.store.get();
        let limits = Limits {
            results: settings.search_limit,
            content_bytes: settings.content_limit_mb << 20,
            include_hidden: settings.show_hidden || settings.search_hidden,
            include_system: settings.show_system,
            skip_common: settings.search_skip_common,
        };
        // Bounded: a slow UI holds the walk back instead of piling up results.
        let (mut sender, batches) = channel(4);
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        // From the start page, every local fixed drive is searched.
        let roots = if fs::is_home_page(&self.current) {
            self.drives
                .iter()
                .filter(|drive| crate::undo::has_recycle_bin(drive))
                .cloned()
                .collect()
        } else {
            vec![self.current.clone()]
        };
        // The thread owns a copy of the library, so `tag:` words can be answered.
        let library = self.library.clone();
        let tags = move |path: &Path, tag: &str| {
            library
                .tags_of(path)
                .iter()
                .any(|known| known.eq_ignore_ascii_case(tag))
        };
        // The index answers when it fully covers the searched folders.
        let indexed = self
            .index
            .as_ref()
            .is_some_and(|index| crate::index::query::covered(&roots, &index.ready_roots()));
        // A thread of its own: walking a large tree takes long.
        std::thread::spawn(move || {
            let sent = std::cell::Cell::new(false);
            let mut send = |batch: Vec<search::Hit>| {
                sent.set(true);
                futures::executor::block_on(sender.send(batch)).ok();
            };
            let failed = indexed
                && crate::index::query::search(&roots, &query, limits, &flag, &tags, &mut send)
                    .is_err();
            // A live search after partial index results would list them twice.
            let answered = indexed && (!failed || sent.get());
            if !answered {
                search::run_with_tags(&roots, &query, limits, &flag, &tags, send);
            }
        });
        // Replaces any folder load or earlier search.
        self.generation += 1;
        self.loading = false;
        self.entries = Arc::default();
        Arc::make_mut(&mut self.selection).clear();
        self.error = None;
        self.search = Some(Search {
            text,
            running: true,
            snippets: HashMap::new(),
            cancelled,
        });
        self.apply_filter();
        next_batch(self.generation, batches, context);
    }

    pub(super) fn found(
        &mut self,
        generation: u64,
        next: Option<(Vec<Hit>, Batches)>,
        context: &ComponentContext<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        match next {
            Some((batch, batches)) => {
                let mut entries = Vec::with_capacity(batch.len());
                for hit in batch {
                    if let (Some(snippet), Some(search)) = (hit.snippet, &mut self.search) {
                        search.snippets.insert(hit.entry.path.clone(), snippet);
                    }
                    entries.push(hit.entry);
                }
                Arc::make_mut(&mut self.entries).extend(entries);
                // ponytail: full sort per batch; the stable sort sees the sorted
                // prefix as one run, so this is close to a merge.
                self.resort();
                next_batch(generation, batches, context);
            }
            None => {
                if let Some(search) = &mut self.search {
                    search.running = false;
                }
            }
        }
    }

    /// Returns to the folder contents.
    pub(super) fn end_search(&mut self, context: &ComponentContext<Self>) {
        if self.search.take().is_some() {
            self.entries = Arc::default();
            Arc::make_mut(&mut self.selection).clear();
            self.apply_filter();
            self.reload(context);
        }
    }

    /// Loads the pane for the selected item, if it is shown and out of date.
    pub(super) fn sync_details(&mut self, context: &ComponentContext<Self>) {
        let settings = self.store.get();
        let target = (settings.show_details
            && self.selection.len() == 1
            && !fs::is_home_page(&self.current))
        .then(|| self.lead_entry())
        .flatten()
        .map(|entry| {
            let key = PaneKey {
                path: entry.path.clone(),
                size: entry.size,
                modified: entry.modified,
                lines: settings.preview_lines.clamp(1, 5000),
            };
            (key, entry.is_dir && !entry.is_link)
        });
        let Some((key, is_folder)) = target else {
            self.pane = None;
            return;
        };
        if self.pane.as_ref().is_some_and(|pane| pane.key == key) {
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let load = key.clone();
        context.spawn_background(move |_| {
            let result = details::read(&load.path, load.lines).map_err(|e| e.to_string());
            Message::DetailsLoaded(load.path, result)
        });
        if is_folder {
            let path = key.path.clone();
            let flag = cancelled.clone();
            context.spawn_background(move |_| {
                let size = details::folder_size(&path, &flag);
                Message::FolderSized(path, size)
            });
        }
        self.pane = Some(Pane {
            key,
            details: None,
            folder_size: None,
            checksum: None,
            cancelled,
        });
    }

    /// The pane, if it still shows `path`.
    pub(super) fn pane_for(&mut self, path: &Path) -> Option<&mut Pane> {
        self.pane.as_mut().filter(|pane| pane.key.path == path)
    }

    pub(super) fn compute_checksum(&mut self, context: &ComponentContext<Self>) {
        let Some(pane) = &mut self.pane else {
            return;
        };
        pane.checksum = Some("Computing…".into());
        let path = pane.key.path.clone();
        let flag = pane.cancelled.clone();
        context.spawn_background(move |_| {
            let sum = details::checksum(&path, &flag).unwrap_or_else(|e| e.to_string());
            Message::Checksum(path, sum)
        });
    }
}
