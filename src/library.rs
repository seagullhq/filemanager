//! Per-path library data: tags, comments, bookmarks, recent files, the order of
//! pinned folders and per-folder view settings.
//!
//! The data is kept in one JSON file next to the settings. Saves go to a
//! temporary file first and then replace the old file, so a crash never leaves
//! half a file. A file that cannot be read is moved aside and the library starts
//! empty; the caller gets a warning to show.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The most recent files kept.
// Library feature that the window does not offer yet.
#[allow(dead_code)]
pub const RECENT_LIMIT: usize = 50;

/// The file format version written to disk.
const VERSION: u32 = 1;

/// How a folder is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    #[default]
    Details,
    List,
    Grid,
    Miller,
}

/// What a folder is sorted by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Created,
    Size,
    Type,
}

/// A column of the details view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Column {
    Name,
    Type,
    Created,
    Modified,
    Size,
}

/// The width of one column, in device independent pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnWidth {
    pub column: Column,
    pub width: u32,
}

/// The view of one folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    pub kind: ViewKind,
    pub sort: SortKey,
    pub descending: bool,
    pub folders_first: bool,
    pub columns: Vec<Column>,
    pub widths: Vec<ColumnWidth>,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            kind: ViewKind::Details,
            sort: SortKey::Name,
            descending: false,
            folders_first: true,
            columns: vec![Column::Name, Column::Modified, Column::Type, Column::Size],
            widths: Vec::new(),
        }
    }
}

/// Everything the library stores. Paths are kept as text, as they are written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    version: u32,
    /// Tags per path.
    tags: BTreeMap<String, Vec<String>>,
    /// One comment per path.
    comments: BTreeMap<String, String>,
    bookmarks: Vec<String>,
    /// Most recent first.
    recent: Vec<String>,
    /// Pinned folders in display order.
    pins: Vec<String>,
    views: BTreeMap<String, ViewSettings>,
}

/// Where the library lives, next to the settings file.
pub fn default_file() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("filemanager-rust")
            .join("library.json"),
    )
}

/// The key a path has in the library.
fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl Library {
    /// Reads the library at `path`. A missing file gives an empty library. A file
    /// that cannot be parsed is renamed to `library.json.damaged-<time>` and an
    /// empty library is returned with a warning.
    pub fn load_or_recover(path: &Path) -> (Self, Option<String>) {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Self::fresh(), None);
            }
            Err(error) => {
                return (
                    Self::fresh(),
                    Some(format!("Cannot read the library: {error}")),
                );
            }
        };
        match serde_json::from_str::<Library>(&text) {
            Ok(mut library) => {
                library.version = VERSION;
                (library, None)
            }
            Err(error) => {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or_default();
                let aside = path.with_file_name(format!(
                    "{}.damaged-{stamp}",
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("library.json")
                ));
                let note = match fs::rename(path, &aside) {
                    Ok(()) => format!(
                        "The library was damaged ({error}). It was moved to {} and a new one started.",
                        aside.display()
                    ),
                    Err(rename_error) => format!(
                        "The library was damaged ({error}) and could not be moved aside ({rename_error})."
                    ),
                };
                (Self::fresh(), Some(note))
            }
        }
    }

    fn fresh() -> Self {
        Self {
            version: VERSION,
            ..Self::default()
        }
    }

    /// Writes the library to `path` atomically: a temporary file is written,
    /// flushed and then renamed over the old file. Parent folders are created.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Cannot create {}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(&Library {
            version: VERSION,
            ..self.clone()
        })?;
        let temporary = path.with_extension("json.tmp");
        {
            let mut file = File::create(&temporary)
                .with_context(|| format!("Cannot write {}", temporary.display()))?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&temporary, path)
            .with_context(|| format!("Cannot replace {}", path.display()))?;
        Ok(())
    }

    // Tags and comments.

    /// The tags of `path`, in the order they were set. Empty when there are none.
    pub fn tags_of(&self, path: &Path) -> &[String] {
        self.tags.get(&key(path)).map_or(&[], Vec::as_slice)
    }

    /// Replaces the tags of `path`. Blank and repeated tags are dropped; no tags
    /// removes the entry.
    pub fn set_tags(&mut self, path: &Path, tags: &[&str]) {
        let mut clean: Vec<String> = Vec::new();
        for tag in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            if !clean.iter().any(|known| known == tag) {
                clean.push(tag.to_string());
            }
        }
        if clean.is_empty() {
            self.tags.remove(&key(path));
        } else {
            self.tags.insert(key(path), clean);
        }
    }

    /// Every path that has `tag`, in path order.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn paths_with_tag(&self, tag: &str) -> Vec<PathBuf> {
        self.tags
            .iter()
            .filter(|(_, tags)| tags.iter().any(|t| t == tag))
            .map(|(path, _)| PathBuf::from(path))
            .collect()
    }

    /// The comment of `path`, if any.
    pub fn comment(&self, path: &Path) -> Option<&str> {
        self.comments.get(&key(path)).map(String::as_str)
    }

    /// Sets the comment of `path`. A blank comment removes it.
    pub fn set_comment(&mut self, path: &Path, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            self.comments.remove(&key(path));
        } else {
            self.comments.insert(key(path), text.to_string());
        }
    }

    // Bookmarks.

    /// The bookmarks in the order they were added.
    pub fn bookmarks(&self) -> Vec<PathBuf> {
        self.bookmarks.iter().map(PathBuf::from).collect()
    }

    /// Adds a bookmark at the end. Adding one twice keeps the first place.
    pub fn add_bookmark(&mut self, path: &Path) {
        let text = key(path);
        if !self.bookmarks.contains(&text) {
            self.bookmarks.push(text);
        }
    }

    pub fn remove_bookmark(&mut self, path: &Path) {
        let text = key(path);
        self.bookmarks.retain(|known| *known != text);
    }

    // Recent files.

    /// Recent files, most recent first.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn recent(&self) -> Vec<PathBuf> {
        self.recent.iter().map(PathBuf::from).collect()
    }

    /// Moves `path` to the front of the recent files and keeps `RECENT_LIMIT`.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn note_recent(&mut self, path: &Path) {
        let text = key(path);
        self.recent.retain(|known| *known != text);
        self.recent.insert(0, text);
        self.recent.truncate(RECENT_LIMIT);
    }

    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn clear_recent(&mut self) {
        self.recent.clear();
    }

    // Pinned folders.

    /// Pinned folders in display order.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn pins(&self) -> Vec<PathBuf> {
        self.pins.iter().map(PathBuf::from).collect()
    }

    /// Pins `path` at the end. A folder that is already pinned keeps its place.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn pin(&mut self, path: &Path) {
        let text = key(path);
        if !self.pins.contains(&text) {
            self.pins.push(text);
        }
    }

    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn unpin(&mut self, path: &Path) {
        let text = key(path);
        self.pins.retain(|known| *known != text);
    }

    /// Moves a pin one place up. Returns `false` when it is not pinned or is
    /// already first.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn move_pin_up(&mut self, path: &Path) -> bool {
        match self.pin_index(path) {
            Some(index) if index > 0 => {
                self.pins.swap(index, index - 1);
                true
            }
            _ => false,
        }
    }

    /// Moves a pin one place down. Returns `false` when it is not pinned or is
    /// already last.
    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    pub fn move_pin_down(&mut self, path: &Path) -> bool {
        match self.pin_index(path) {
            Some(index) if index + 1 < self.pins.len() => {
                self.pins.swap(index, index + 1);
                true
            }
            _ => false,
        }
    }

    // Library feature that the window does not offer yet.
    #[allow(dead_code)]
    fn pin_index(&self, path: &Path) -> Option<usize> {
        let text = key(path);
        self.pins.iter().position(|known| *known == text)
    }

    // View settings.

    /// The view of `path`, or `None` when it has the default view.
    pub fn view(&self, path: &Path) -> Option<&ViewSettings> {
        self.views.get(&key(path))
    }

    /// Stores the view of `path`. Setting the default view removes the entry.
    pub fn set_view(&mut self, path: &Path, view: ViewSettings) {
        if view == ViewSettings::default() {
            self.views.remove(&key(path));
        } else {
            self.views.insert(key(path), view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder under the system temp directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("fm-library-{name}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn tags_and_lookup_by_path() {
        let mut library = Library::default();
        let a = Path::new("/work/a.txt");
        library.set_tags(a, &["draft", " draft ", "", "todo"]);
        assert_eq!(library.tags_of(a), ["draft", "todo"]);
        assert_eq!(library.paths_with_tag("todo"), vec![PathBuf::from(a)]);
        library.set_tags(a, &[]);
        assert!(library.tags_of(a).is_empty());
    }

    #[test]
    fn pins_move_up_and_down() {
        let mut library = Library::default();
        for name in ["a", "b", "c"] {
            library.pin(Path::new(name));
        }
        assert!(library.move_pin_up(Path::new("c")));
        assert!(!library.move_pin_up(Path::new("a")));
        assert!(library.move_pin_down(Path::new("a")));
        assert_eq!(
            library.pins(),
            vec![PathBuf::from("c"), PathBuf::from("a"), PathBuf::from("b")]
        );
    }

    #[test]
    fn recent_is_capped_and_moves_to_front() {
        let mut library = Library::default();
        for index in 0..(RECENT_LIMIT + 5) {
            library.note_recent(Path::new(&format!("f{index}")));
        }
        library.note_recent(Path::new("f10"));
        let recent = library.recent();
        assert_eq!(recent.len(), RECENT_LIMIT);
        assert_eq!(recent[0], PathBuf::from("f10"));
    }

    #[test]
    fn round_trip_through_a_file() {
        let dir = TempDir::new("round");
        let file = dir.0.join("nested").join("library.json");
        let mut library = Library::default();
        library.set_comment(Path::new("x"), "note");
        library.add_bookmark(Path::new("y"));
        library.set_view(
            Path::new("z"),
            ViewSettings {
                kind: ViewKind::Grid,
                sort: SortKey::Size,
                ..ViewSettings::default()
            },
        );
        library.save(&file).unwrap();
        let (loaded, warning) = Library::load_or_recover(&file);
        assert!(warning.is_none());
        assert_eq!(loaded.comment(Path::new("x")), Some("note"));
        assert_eq!(loaded.bookmarks(), vec![PathBuf::from("y")]);
        assert_eq!(loaded.view(Path::new("z")).unwrap().kind, ViewKind::Grid);
        assert!(!file.with_extension("json.tmp").exists());
    }

    #[test]
    fn damaged_file_is_moved_aside() {
        let dir = TempDir::new("damaged");
        let file = dir.0.join("library.json");
        fs::write(&file, "{ not json").unwrap();
        let (library, warning) = Library::load_or_recover(&file);
        assert!(library.pins().is_empty());
        assert!(warning.is_some());
        assert!(!file.exists());
        let moved = fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("library.json.damaged-")
            });
        assert!(moved);
    }

    #[test]
    fn missing_file_gives_empty_library_without_warning() {
        let dir = TempDir::new("missing");
        let (library, warning) = Library::load_or_recover(&dir.0.join("none.json"));
        assert!(warning.is_none());
        assert!(library.bookmarks().is_empty());
    }
}
