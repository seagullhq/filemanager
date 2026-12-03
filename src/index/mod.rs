//! Persistent full-text index of chosen folders, kept in SQLite FTS5.
//!
//! One background thread (`service`) owns the only writing connection. It
//! crawls new roots (`crawl`), catches up after the app was closed
//! (`reconcile`) and follows changes (`watch`). Searches open their own
//! read-only connection (`query`); WAL lets them run during writes.
//!
//! Contract between the submodules: the types below, plus
//! - `store`: `Store` over one `rusqlite::Connection`.
//! - `extract::document_text`: the text of one file, or `None`.
//! - `crawl::crawl`, `reconcile::reconcile`: walk a root into the store.
//! - `watch::Watcher`: debounced change events.
//! - `query::search`: answers a `search::Query` from the index.
//! - `service::IndexService`: the handle the UI keeps.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub mod crawl;
pub mod extract;
pub mod query;
pub mod reconcile;
pub mod service;
pub mod store;
pub mod watch;

/// What the index knows about one file or folder, besides its text.
#[derive(Clone, Debug, PartialEq)]
pub struct FileRecord {
    /// Absolute, simplified with `dunce` (no `\\?\`).
    pub path: PathBuf,
    /// The last path component.
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Windows file attributes (0 elsewhere).
    pub attributes: u32,
}

impl FileRecord {
    pub fn from_metadata(path: &Path, metadata: &std::fs::Metadata) -> Self {
        #[cfg(windows)]
        let attributes = std::os::windows::fs::MetadataExt::file_attributes(metadata);
        #[cfg(not(windows))]
        let attributes = 0;
        let path = dunce::simplified(path).to_path_buf();
        Self {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path,
            is_dir: metadata.is_dir(),
            is_link: metadata.is_symlink(),
            size: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            attributes,
        }
    }
}

/// How far a root is.
#[derive(Clone, Debug, PartialEq)]
pub enum RootState {
    /// First walk running; items stored so far.
    Crawling {
        done: u64,
    },
    /// Catching up with changes made while the app was closed.
    Reconciling {
        done: u64,
    },
    /// Searches can use the index for this root.
    Ready,
    Failed(String),
}

/// What the UI shows about the index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub roots: Vec<(PathBuf, RootState)>,
    /// Changed paths waiting to be written.
    pub pending: usize,
}

/// Indexing limits, taken from the settings.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Larger files are stored without text.
    pub content_bytes: u64,
    pub include_hidden: bool,
    pub include_system: bool,
    pub skip_common: bool,
}

/// Threads for walking, extracting and confirming. Each may hold one file's
/// text (up to the content limit), so this bounds memory more than speed:
/// the disk is the limit past a few readers.
pub const WORKERS: usize = 4;

/// `%LOCALAPPDATA%\filemanager\index.db`.
pub fn index_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("filemanager")
        .join("index.db")
}

/// Nanoseconds since the Unix epoch, as stored in SQLite (negative before it).
pub fn to_nanos(time: Option<SystemTime>) -> Option<i64> {
    let time = time?;
    Some(match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).ok()?,
        Err(before) => -i64::try_from(before.duration().as_nanos()).ok()?,
    })
}

pub fn from_nanos(nanos: Option<i64>) -> Option<SystemTime> {
    let nanos = nanos?;
    let magnitude = std::time::Duration::from_nanos(nanos.unsigned_abs());
    if nanos >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(magnitude)
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(magnitude)
    }
}
