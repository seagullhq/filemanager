//! Tabs. The active tab lives in the fields of the window; the others are parked here.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows_reactor::ComponentContext;

use super::FileManager;
use crate::fs;
use crate::selection::Selection;
use crate::settings::NewTabFolder;

#[derive(Clone, Default)]
pub struct Tab {
    pub current: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    selection: Arc<Selection>,
}

impl Tab {
    pub fn new(current: PathBuf) -> Self {
        Self {
            current,
            ..Self::default()
        }
    }
}

/// The name of a folder as tabs and shortcuts show it.
pub fn folder_label(path: &Path) -> String {
    if fs::is_home_page(path) {
        return "Home".into();
    }
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl FileManager {
    fn park(&mut self) {
        self.tabs[self.active_tab] = Tab {
            current: self.current.clone(),
            back: self.back.clone(),
            forward: self.forward.clone(),
            selection: self.selection.clone(),
        };
    }

    pub(super) fn show_tab(&mut self, index: usize, context: &ComponentContext<Self>) {
        self.active_tab = index;
        let tab = std::mem::take(&mut self.tabs[index]);
        self.current = tab.current;
        self.back = tab.back;
        self.forward = tab.forward;
        self.show_current(context);
        // Kept until the load finishes, which drops what no longer exists.
        self.selection = tab.selection;
    }

    pub(super) fn switch_tab(&mut self, index: usize, context: &ComponentContext<Self>) {
        if index != self.active_tab && index < self.tabs.len() {
            self.park();
            self.show_tab(index, context);
        }
    }

    /// Opens a tab at the current folder, or at the start page if chosen.
    pub(super) fn new_tab(&mut self, context: &ComponentContext<Self>) {
        let folder = match self.store.get().new_tab_folder {
            NewTabFolder::Current => self.current.clone(),
            NewTabFolder::Home => PathBuf::new(),
        };
        self.park();
        let index = if self.store.get().new_tab_at_end {
            self.tabs.len()
        } else {
            self.active_tab + 1
        };
        self.tabs.insert(index, Tab::new(folder));
        self.show_tab(index, context);
    }

    /// The last tab stays open.
    pub(super) fn close_tab(&mut self, index: usize, context: &ComponentContext<Self>) {
        if self.tabs.len() == 1 || index >= self.tabs.len() {
            return;
        }
        self.park();
        let removed = self.tabs.remove(index);
        self.closed.push(removed);
        if index == self.active_tab {
            self.show_tab(index.min(self.tabs.len() - 1), context);
        } else {
            if index < self.active_tab {
                self.active_tab -= 1;
            }
            self.remember_session();
        }
    }

    /// Opens `folder` in a new tab and shows it.
    pub(super) fn open_in_new_tab(&mut self, folder: PathBuf, context: &ComponentContext<Self>) {
        self.park();
        let index = if self.store.get().new_tab_at_end {
            self.tabs.len()
        } else {
            self.active_tab + 1
        };
        self.tabs.insert(index, Tab::new(folder));
        self.settings_open = false;
        self.show_tab(index, context);
    }

    pub(super) fn reopen_tab(&mut self, context: &ComponentContext<Self>) {
        if let Some(tab) = self.closed.pop() {
            self.park();
            self.tabs.push(tab);
            self.show_tab(self.tabs.len() - 1, context);
        }
    }

    pub(super) fn cycle_tab(&mut self, forward: bool, context: &ComponentContext<Self>) {
        let count = self.tabs.len();
        let step = if forward { 1 } else { count - 1 };
        self.switch_tab((self.active_tab + step) % count, context);
    }

    /// Saves the open folders, for the next start.
    pub(super) fn remember_session(&mut self) {
        let current = self.current.clone();
        let open: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                if index == self.active_tab {
                    current.clone()
                } else {
                    tab.current.clone()
                }
            })
            .collect();
        self.store.update(|s| {
            s.visit(&current);
            s.last_folder = Some(current);
            s.open_tabs = open;
        });
    }
}
