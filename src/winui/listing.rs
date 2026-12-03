//! The entries of the shown folder: loading, sorting, filtering and what is
//! selected among them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows_reactor::*;

use super::{FileManager, Message};
use crate::fs::{self, Entry, SortOptions};
use crate::settings;

impl FileManager {
    pub(super) fn loaded(
        &mut self,
        generation: u64,
        result: Result<Vec<Entry>, String>,
        context: &ComponentContext<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        // A reload keeps the selection; a newly shown folder has none.
        let fresh = self.entries.is_empty();
        match result {
            Ok(entries) => self.entries = Arc::new(entries),
            Err(error) => {
                self.entries = Arc::default();
                self.error = Some(error);
            }
        }
        self.apply_folder_sizes();
        self.resort();
        self.load_thumbnails(context);
        self.load_children(context);
        if fresh {
            let settings = self.store.get();
            let first = self.visible.first().map(|&i| self.entries[i].path.clone());
            if settings.select_first
                && self.selection.is_empty()
                && let Some(first) = first
            {
                Arc::make_mut(&mut self.selection).select(&first);
            }
            if settings.auto_folder_sizes && self.search.is_none() {
                self.compute_folder_sizes(context);
            }
        }
    }

    /// Reads the current folder off the UI thread. The start page lists folders and drives.
    pub(super) fn reload(&mut self, context: &ComponentContext<Self>) {
        // Search results are not replaced by the folder contents.
        if self.search.is_some() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let path = self.current.clone();
        self.loading = true;
        if fs::is_home_page(&path) {
            self.load_drive_info(context);
            self.loading = false;
            self.entries = Arc::default();
            self.apply_filter();
        } else {
            context.spawn_background(move |_| Message::Loaded {
                generation,
                result: fs::read_dir(&path).map_err(|error| format!("{error:#}")),
            });
        }
    }

    /// Asks each drive on its own, so that a slow one holds back no other.
    pub(super) fn load_drive_info(&self, context: &ComponentContext<Self>) {
        for drive in self.drives.clone() {
            context.spawn_background(move |_| {
                let info = fs::drive_info(&drive);
                Message::DriveInfo(drive, info)
            });
        }
    }

    /// The start page lists drives, unless it shows search results.
    pub(super) fn drives_shown(&self) -> bool {
        fs::is_home_page(&self.current) && self.search.is_none()
    }

    /// Sorts and filters the entries according to the settings.
    pub(super) fn resort(&mut self) {
        if !self.drives_shown() {
            let settings = self.store.get();
            let options = SortOptions {
                key: settings.sort_key,
                ascending: settings.ascending,
                folders_first: settings.folders_first,
                names: settings.name_order,
            };
            let entries: &mut Vec<Entry> = Arc::make_mut(&mut self.entries);
            fs::sort(entries, options);
        }
        self.apply_filter();
    }

    /// Recomputes the visible rows from the filter text and the hidden toggle.
    pub(super) fn apply_filter(&mut self) {
        let settings = self.store.get();
        let home = self.drives_shown();
        // Search results already match, and the walk decided about hidden items.
        let searching = self.search.is_some();
        let query = if searching {
            String::new()
        } else {
            self.filter.to_lowercase()
        };
        let visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| home || searching || settings.show_hidden || !e.is_hidden)
            .filter(|(_, e)| home || searching || settings.show_system || !e.is_system)
            .filter(|(_, e)| {
                // Every name matches an empty query.
                if query.is_empty() {
                    return true;
                }
                let name = e.name.to_lowercase();
                match settings.filter_match {
                    settings::FilterMatch::Anywhere => name.contains(&query),
                    settings::FilterMatch::Start => name.starts_with(&query),
                }
            })
            .map(|(index, _)| index)
            .collect();
        self.visible = Arc::new(visible);
        self.revision += 1;
        // Filtered out rows must not stay selected. While loading there are no rows yet.
        if !self.loading {
            let order: Vec<&Path> = self
                .visible
                .iter()
                .map(|&index| self.entries[index].path.as_path())
                .collect();
            Arc::make_mut(&mut self.selection).retain(&order);
        }
    }

    /// The entry selected last.
    pub(super) fn lead_entry(&self) -> Option<&Entry> {
        let lead = self.selection.lead()?;
        self.entries.iter().find(|entry| entry.path == lead)
    }

    /// The selected folder, or else the shown one.
    /// The selected item, or else the shown folder.
    pub(super) fn target_path(&self) -> PathBuf {
        match self.lead_entry() {
            Some(entry) if self.selection.len() == 1 => entry.path.clone(),
            _ => self.current.clone(),
        }
    }

    pub(super) fn target_folder(&self) -> PathBuf {
        match self.lead_entry() {
            Some(entry) if self.selection.len() == 1 && entry.is_dir => entry.path.clone(),
            _ => self.current.clone(),
        }
    }

    /// The selected paths, top to bottom.
    pub(super) fn selected(&self) -> Vec<PathBuf> {
        if self.drives_shown() {
            return Vec::new();
        }
        self.visible
            .iter()
            .map(|&index| &self.entries[index].path)
            .filter(|path| self.selection.contains(path))
            .cloned()
            .collect()
    }

    /// Selects the listed names that match the glob, ignoring case.
    pub(super) fn select_matching(&mut self, pattern: &str) {
        let glob = globset::GlobBuilder::new(pattern)
            .case_insensitive(true)
            .build();
        let matcher = match glob {
            Ok(glob) => glob.compile_matcher(),
            Err(error) => {
                self.error = Some(error.to_string());
                return;
            }
        };
        let found: Vec<_> = self
            .visible
            .iter()
            .map(|&index| &self.entries[index])
            .filter(|entry| matcher.is_match(&entry.name))
            .map(|entry| entry.path.clone())
            .collect();
        if found.is_empty() {
            self.error = Some(format!("Nothing matches \"{pattern}\""));
            return;
        }
        Arc::make_mut(&mut self.selection).set(found);
        self.error = None;
        self.naming = None;
    }
}
