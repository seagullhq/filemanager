//! Moving between folders and opening items.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows_reactor::*;

use super::commands::Command;
use super::{FileManager, Message};
use crate::fs;
use crate::terminal;

impl FileManager {
    pub(super) fn navigate(&mut self, path: PathBuf, context: &ComponentContext<Self>) {
        if path != self.current {
            self.back.push(std::mem::replace(&mut self.current, path));
            self.forward.clear();
        }
        self.show_current(context);
    }

    /// Resets the inputs and selection, then loads the current folder.
    pub(super) fn show_current(&mut self, context: &ComponentContext<Self>) {
        self.remember_session();
        self.settings_open = false;
        self.path_editing = false;
        self.search = None;
        self.pane = None;
        self.address = self.current.display().to_string();
        self.filter.clear();
        self.entries = Arc::default();
        self.visible = Arc::default();
        self.revision += 1;
        Arc::make_mut(&mut self.selection).clear();
        self.last_press = None;
        self.naming = None;
        self.batch = None;
        self.menu = None;
        self.suggestions.clear();
        self.collapse = None;
        self.press_origin = None;
        self.sizes.forget();
        self.error = None;
        self.watch_current(context);
        self.reload(context);
        // The keyboard must not stay in a field that no longer matters.
        self.focus_later(context);
    }

    /// Enters a folder or opens a file with the application the system chooses.
    pub(super) fn open(&mut self, path: PathBuf, context: &ComponentContext<Self>) {
        if fs::is_home_page(&path) {
            self.navigate(path, context);
            return;
        }
        let known = self.entries.iter().find(|entry| entry.path == path);
        match known {
            Some(entry) if entry.is_broken => {
                self.error = Some(format!("The link \"{}\" is broken", entry.name));
            }
            Some(entry) if entry.is_dir => self.navigate(path, context),
            Some(_) if self.plays_here(&path) => self.play_audio(path, context),
            Some(_) => open_outside(path, context),
            // A typed path: looking at it can be slow on a network drive.
            None => {
                context.spawn_background(move |_| {
                    if path.is_dir() {
                        Message::Go(path)
                    } else if path.is_file() {
                        Message::Opened(open_error(&path))
                    } else {
                        Message::Opened(Some(format!("{} does not exist", path.display())))
                    }
                });
            }
        }
    }

    /// A command of the sidebar menu, which acts on a folder of the sidebar.
    pub(super) fn run_on(
        &mut self,
        command: Command,
        path: PathBuf,
        context: &ComponentContext<Self>,
    ) {
        match command {
            Command::Open => self.navigate(path, context),
            Command::OpenInNewTab => self.open_in_new_tab(path, context),
            Command::Pin => self.toggle_pin(path),
            Command::Terminal => {
                if let Err(error) = terminal::open(&path, self.store.get().terminal) {
                    self.error = Some(format!("{error:#}"));
                }
            }
            other => self.run(other, context),
        }
    }

    pub(super) fn toggle_pin(&mut self, folder: PathBuf) {
        if fs::is_home_page(&folder) {
            return;
        }
        self.store.update(|s| {
            if let Some(at) = s.pinned.iter().position(|pin| *pin == folder) {
                s.pinned.remove(at);
            } else {
                s.pinned.push(folder);
            }
        });
    }

    pub(super) fn set_folder_view(
        &mut self,
        mode: Option<crate::settings::ViewMode>,
        context: &ComponentContext<Self>,
    ) {
        let folder = self.current.clone();
        match mode {
            Some(mode) => {
                let mut view = self.library.view(&folder).cloned().unwrap_or_default();
                view.kind = match mode {
                    crate::settings::ViewMode::Details => crate::library::ViewKind::Details,
                    crate::settings::ViewMode::List => crate::library::ViewKind::List,
                    crate::settings::ViewMode::Grid => crate::library::ViewKind::Grid,
                    crate::settings::ViewMode::Miller => crate::library::ViewKind::Miller,
                };
                self.library.set_view(&folder, view);
            }
            None => self.library.set_view(&folder, Default::default()),
        }
        if let Some(file) = &self.library_file
            && let Err(error) = self.library.save(file)
        {
            self.error = Some(format!("{error:#}"));
        }
        self.load_thumbnails(context);
        self.load_children(context);
    }
}

pub(super) fn open_error(path: &Path) -> Option<String> {
    open::that_detached(path)
        .err()
        .map(|error| format!("Cannot open {}: {error}", path.display()))
}

pub(super) fn open_outside(path: PathBuf, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| Message::Opened(open_error(&path)));
}
