//! Every command of the window, its name and its keys. The keyboard, the context
//! menu and the command palette all run commands from here.

use std::collections::BTreeMap;
use std::path::PathBuf;

use windows_reactor::ComponentContext;

use super::{Confirm, FileManager, Message, Naming};
use crate::fs;
use crate::ops::Job;
use crate::settings::BackspaceKey;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Open,
    OpenInNewTab,
    Back,
    Forward,
    Up,
    Refresh,
    EditAddress,
    Filter,
    SearchSubfolders,
    Palette,
    NewTab,
    CloseTab,
    ReopenTab,
    NextTab,
    PreviousTab,
    NewFolder,
    NewFile,
    Rename,
    Cut,
    Copy,
    Paste,
    CopyPath,
    Duplicate,
    Compress,
    Extract,
    Trash,
    Delete,
    Undo,
    Redo,
    SelectAll,
    SelectPattern,
    InvertSelection,
    ToggleHidden,
    ToggleSidebar,
    ToggleDetails,
    Properties,
    Terminal,
    Pin,
    FolderSizes,
    PlayPause,
    StopAudio,
    Settings,
    ClearRecent,
    OpenWith,
    Eject,
    RecycleBin,
    Permissions,
    Compare,
    Preview,
    Library,
    RemoteConnect,
    SecureDelete,
    CompareBoth,
    Bookmark,
    RemoteUp,
    RemoteDownload,
    RemoteUpload,
    RemoteClose,
    RemoteMake,
    RemoteDelete,
    RemoteRename,
    RemoteCancel,
    SaveSearch,
    SavedSearches,
}

/// The commands the palette lists, in order.
pub const PALETTE: [Command; 62] = {
    use Command::*;
    [
        Open,
        Back,
        Forward,
        Up,
        Refresh,
        EditAddress,
        Filter,
        SearchSubfolders,
        NewTab,
        CloseTab,
        ReopenTab,
        NextTab,
        PreviousTab,
        NewFolder,
        NewFile,
        Rename,
        Cut,
        Copy,
        Paste,
        CopyPath,
        Compress,
        Extract,
        Trash,
        Delete,
        Undo,
        Redo,
        SelectAll,
        ToggleHidden,
        ToggleSidebar,
        ToggleDetails,
        Properties,
        Terminal,
        Pin,
        Duplicate,
        SelectPattern,
        InvertSelection,
        FolderSizes,
        PlayPause,
        StopAudio,
        Settings,
        ClearRecent,
        OpenWith,
        Eject,
        RecycleBin,
        Permissions,
        Compare,
        Preview,
        Library,
        RemoteConnect,
        SecureDelete,
        CompareBoth,
        Bookmark,
        RemoteUp,
        RemoteDownload,
        RemoteUpload,
        RemoteClose,
        RemoteMake,
        RemoteDelete,
        RemoteRename,
        RemoteCancel,
        SaveSearch,
        SavedSearches,
    ]
};

impl Command {
    pub fn label(self) -> &'static str {
        use Command::*;
        match self {
            Open => "Open",
            OpenInNewTab => "Open in a new tab",
            Back => "Back",
            Forward => "Forward",
            Up => "Up one level",
            Refresh => "Refresh",
            EditAddress => "Edit address",
            Filter => "Filter by name",
            SearchSubfolders => "Search subfolders",
            Palette => "Command palette",
            NewTab => "New tab",
            CloseTab => "Close tab",
            ReopenTab => "Reopen closed tab",
            NextTab => "Next tab",
            PreviousTab => "Previous tab",
            NewFolder => "New folder",
            NewFile => "New file",
            Rename => "Rename",
            Cut => "Cut",
            Copy => "Copy",
            Paste => "Paste",
            CopyPath => "Copy path",
            Duplicate => "Duplicate",
            Compress => "Compress to zip",
            Extract => "Extract archive",
            Trash => "Move to trash",
            Delete => "Delete permanently",
            Undo => "Undo",
            Redo => "Redo",
            SelectAll => "Select all",
            SelectPattern => "Select by pattern",
            InvertSelection => "Invert selection",
            ToggleHidden => "Show or hide hidden files",
            ToggleSidebar => "Show or hide sidebar",
            ToggleDetails => "Show or hide details",
            Properties => "Properties",
            Terminal => "Open terminal here",
            Pin => "Pin or unpin folder",
            FolderSizes => "Calculate folder sizes",
            PlayPause => "Play or pause audio",
            StopAudio => "Stop audio",
            Settings => "Settings",
            ClearRecent => "Clear recent folders",
            OpenWith => "Open with",
            Eject => "Eject drive",
            RecycleBin => "Recycle Bin",
            Permissions => "Permissions and owner",
            Compare => "Compare with the selected folder",
            Preview => "Preview the selected item",
            Library => "Tags, comment and bookmark",
            RemoteConnect => "Connect to a server",
            SecureDelete => "Delete securely",
            CompareBoth => "Compare and sync both ways",
            Bookmark => "Bookmark or unbookmark folder",
            RemoteUp => "Server: folder up",
            RemoteDownload => "Server: download the named item",
            RemoteUpload => "Server: upload the selection",
            RemoteClose => "Server: disconnect",
            RemoteMake => "Server: new folder named in the Name field",
            RemoteDelete => "Server: delete the item named in the Name field",
            RemoteRename => "Server: rename, Name field as old name > new name",
            RemoteCancel => "Server: cancel the transfer",
            SaveSearch => "Save the search text as a saved search",
            SavedSearches => "Run a saved search",
        }
    }

    /// The shortcut as menus show it.
    pub fn keys(self) -> &'static str {
        use Command::*;
        match self {
            Open => "Enter",
            Back => "Alt+Left",
            Forward => "Alt+Right",
            Up => "Alt+Up",
            Refresh => "F5",
            EditAddress => "Ctrl+L",
            Filter => "Ctrl+F",
            SearchSubfolders => "Ctrl+Shift+F",
            Palette => "Ctrl+Shift+P",
            NewTab => "Ctrl+T",
            CloseTab => "Ctrl+W",
            ReopenTab => "Ctrl+Shift+T",
            NextTab => "Ctrl+Tab",
            PreviousTab => "Ctrl+Shift+Tab",
            NewFolder => "Ctrl+Shift+N",
            NewFile => "Ctrl+Alt+N",
            Rename => "F2",
            Cut => "Ctrl+X",
            Copy => "Ctrl+C",
            Paste => "Ctrl+V",
            CopyPath => "Ctrl+Shift+C",
            Duplicate => "Ctrl+Shift+D",
            Trash => "Delete",
            Delete => "Shift+Delete",
            Undo => "Ctrl+Z",
            Redo => "Ctrl+Y",
            SelectAll => "Ctrl+A",
            SelectPattern => "Ctrl+Shift+A",
            InvertSelection => "Ctrl+Shift+I",
            ToggleHidden => "Ctrl+H",
            ToggleDetails => "Ctrl+I",
            Properties => "Alt+Enter",
            Terminal => "Ctrl+Alt+T",
            Pin => "Ctrl+D",
            FolderSizes => "Ctrl+Shift+S",
            PlayPause => "Ctrl+P",
            Settings => "Ctrl+,",
            OpenInNewTab | Compress | Extract | ToggleSidebar | StopAudio | ClearRecent
            | OpenWith | Eject | RecycleBin | Permissions | Compare | Preview | Library
            | RemoteConnect | SecureDelete | CompareBoth | Bookmark | RemoteUp | RemoteDownload
            | RemoteUpload | RemoteClose | RemoteMake | RemoteDelete | RemoteRename
            | RemoteCancel | SaveSearch | SavedSearches => "",
        }
    }
}

impl FileManager {
    pub(super) fn run(&mut self, command: Command, context: &ComponentContext<Self>) {
        use Command as C;
        let message = match command {
            C::Back => Message::Back,
            C::Forward => Message::Forward,
            C::Up => Message::Up,
            C::Refresh => Message::Refresh,
            C::NewTab => Message::NewTab,
            C::CloseTab => Message::CloseTab(self.active_tab),
            C::Cut => Message::Copy { cut: true },
            C::Copy => Message::Copy { cut: false },
            C::Paste => Message::Paste,
            C::Compress => Message::Compress,
            C::Trash => Message::Trash,
            C::Delete => Message::AskDelete,
            C::Undo => Message::Undo,
            C::Redo => Message::Redo,
            C::SelectAll => Message::SelectAll,
            C::Terminal => Message::OpenTerminal,
            C::OpenWith => Message::OpenWith,
            C::Eject => Message::Eject,
            C::RecycleBin => Message::RecycleBin,
            C::Permissions => Message::Permissions,
            C::Compare => Message::Compare,
            C::Preview => Message::Preview,
            C::Library => Message::LibraryInfo,
            C::RemoteConnect => Message::AskRemote,
            C::SecureDelete => Message::AskSecure,
            C::CompareBoth => Message::CompareBoth,
            C::Bookmark => Message::Bookmark,
            C::RemoteUp => Message::RemoteUp,
            C::RemoteDownload => Message::RemoteDownload,
            C::RemoteUpload => Message::RemoteUpload,
            C::RemoteClose => Message::RemoteClose,
            C::RemoteMake => Message::RemoteMake,
            C::RemoteDelete => Message::RemoteDelete,
            C::RemoteRename => Message::RemoteRename,
            C::RemoteCancel => Message::RemoteCancel,
            C::SaveSearch => Message::AskSaveSearch,
            C::SavedSearches => Message::AskSavedSearch,
            C::Pin => Message::TogglePin,
            C::Settings => Message::ToggleSettings,
            C::SearchSubfolders => Message::Search,
            C::EditAddress => {
                if !self.settings_open {
                    self.handle(Message::EditPath(true), context);
                    self.focus_later(context);
                }
                return;
            }
            C::Filter => {
                self.settings_open = false;
                self.focus_search = true;
                self.focus_later(context);
                return;
            }
            C::Palette => return self.toggle_palette(context),
            C::ReopenTab => return self.reopen_tab(context),
            C::NextTab => return self.cycle_tab(true, context),
            C::PreviousTab => return self.cycle_tab(false, context),
            C::Open => {
                if let Some(path) = self.lead_entry().map(|entry| entry.path.clone()) {
                    self.open(path, context);
                }
                return;
            }
            C::OpenInNewTab => {
                let folder = self.target_folder();
                return self.open_in_new_tab(folder, context);
            }
            C::NewFolder | C::NewFile | C::Rename | C::SelectPattern => {
                return self.ask_name(command, context);
            }
            C::CopyPath => return self.copy_paths(),
            C::Duplicate => return self.duplicate(context),
            C::Extract => return self.extract(context),
            C::InvertSelection => {
                let order = self.order();
                let mut selection = std::mem::take(&mut self.selection);
                let order: Vec<_> = order.iter().map(PathBuf::as_path).collect();
                selection.invert(&order);
                self.selection = selection;
                return;
            }
            C::ToggleHidden => Message::Change(Box::new(|s| s.show_hidden = !s.show_hidden)),
            C::ToggleSidebar => Message::Change(Box::new(|s| s.show_sidebar = !s.show_sidebar)),
            C::ToggleDetails => Message::Change(Box::new(|s| s.show_details = !s.show_details)),
            C::Properties => Message::Change(Box::new(|s| s.show_details = true)),
            C::ClearRecent => Message::Change(Box::new(|s| s.recent.clear())),
            C::FolderSizes => return self.compute_folder_sizes(context),
            C::PlayPause => {
                self.audio.toggle_pause();
                return;
            }
            C::StopAudio => {
                self.audio.stop();
                return;
            }
        };
        self.handle(message, context);
    }

    /// The shown paths, top to bottom.
    pub(super) fn order(&self) -> Vec<PathBuf> {
        self.visible
            .iter()
            .map(|&index| self.entries[index].path.clone())
            .collect()
    }

    /// Opens the bar that asks for a name or a pattern.
    fn ask_name(&mut self, command: Command, context: &ComponentContext<Self>) {
        // The bar belongs to the file list.
        if self.settings_open || fs::is_home_page(&self.current) {
            return;
        }
        let (naming, name) = match command {
            Command::NewFolder => (Naming::Folder, "New folder".to_string()),
            Command::NewFile => (Naming::File, "New file.txt".to_string()),
            Command::SelectPattern => (Naming::Select, "*".to_string()),
            _ => match self.selected().as_slice() {
                [] => return,
                [path] => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    (Naming::Rename(path.clone()), name.into_owned())
                }
                _ => return self.start_batch_rename(context),
            },
        };
        self.batch = None;
        self.error = None;
        self.naming = Some((naming, name));
        self.focus_later(context);
    }

    fn copy_paths(&mut self) {
        let quoted = self.store.get().quote_paths;
        let paths: Vec<_> = self
            .selected()
            .iter()
            .map(|path| match path.display().to_string() {
                path if quoted => format!("\"{path}\""),
                path => path,
            })
            .collect();
        if paths.is_empty() {
            return;
        }
        let copied = arboard::Clipboard::new().and_then(|mut c| c.set_text(paths.join("\n")));
        if let Err(error) = copied {
            self.error = Some(error.to_string());
        }
    }

    /// Copies each selected item beside itself.
    fn duplicate(&mut self, context: &ComponentContext<Self>) {
        // Search results can live in different folders.
        let mut folders: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for path in self.selected() {
            if let Some(parent) = path.parent() {
                folders.entry(parent.to_path_buf()).or_default().push(path);
            }
        }
        for (into, sources) in folders {
            self.submit(Job::Copy { sources, into }, context);
        }
    }

    fn extract(&mut self, context: &ComponentContext<Self>) {
        if !self.selected().iter().any(|p| crate::ops::is_archive(p)) {
            self.error = Some("Select a zip, tar, tar.gz or 7z file to extract".into());
            return;
        }
        self.handle(Message::Extract, context);
    }

    /// What a key does. `typing` tells that a text field has the keyboard.
    pub(super) fn key(&mut self, key: super::keys::Key, context: &ComponentContext<Self>) {
        use super::keys::Action;
        // A question has to be answered with its buttons; only a second
        // Shift+Delete confirms a permanent deletion.
        if self.confirm.is_some() {
            if key.is_permanent_delete() && matches!(self.confirm, Some(Confirm::Delete(_))) {
                self.handle(
                    Message::DialogClosed(windows_reactor::ContentDialogResult::Secondary),
                    context,
                );
            }
            return;
        }
        // While a name or a path is asked, Enter answers that and never opens
        // the selected file, even if the field does not have the keyboard.
        let asked = self.naming.is_some() || self.batch.is_some() || self.path_editing;
        let key = super::keys::Key {
            typing: key.typing || (asked && key.is_enter()),
            ..key
        };
        match key.action_with(
            self.palette_open(),
            self.settings_open,
            &self.store.get().custom_shortcuts,
        ) {
            Some(Action::Run(command)) => self.run(command, context),
            Some(Action::Submit) => self.submit_field(context),
            Some(Action::Cancel) => {
                self.cancel(context);
                // A closed field would pass the keyboard to its neighbour.
                self.focus_later(context);
            }
            Some(Action::Erase) => {
                let command = match self.store.get().backspace {
                    BackspaceKey::Up => Command::Up,
                    BackspaceKey::Back => Command::Back,
                };
                self.run(command, context);
            }
            Some(Action::Move { step, extend }) => self.move_selection(step, extend, context),
            Some(Action::Complete) => self.complete_path(context),
            None => {}
        }
    }

    /// Enter in whichever field is open.
    fn submit_field(&mut self, context: &ComponentContext<Self>) {
        if self.palette_open() {
            self.run_palette(None, context);
        } else if self.batch.is_some() {
            self.apply_batch_rename(context);
        } else if self.path_editing {
            self.handle(Message::SubmitAddress, context);
        } else if self.naming.is_some() {
            self.handle(Message::ConfirmName, context);
        } else {
            return;
        }
        self.focus_later(context);
    }

    /// Escape closes whatever is on top.
    fn cancel(&mut self, context: &ComponentContext<Self>) {
        if self.menu.is_some() {
            self.menu = None;
        } else if self.palette_open() {
            self.command_palette = None;
        } else if self.settings_open {
            self.settings_open = false;
        } else if self.conflict.is_some() {
            self.answer(None);
        } else if self.path_editing {
            self.path_editing = false;
        } else if self.batch.is_some() {
            self.batch = None;
        } else if self.naming.is_some() {
            self.naming = None;
        } else if self.search.is_some() {
            self.handle(Message::EndSearch, context);
        } else {
            self.selection.clear();
        }
    }

    /// Moves by `step` rows, starting at an end if nothing is selected.
    fn move_selection(&mut self, step: isize, extend: bool, context: &ComponentContext<Self>) {
        let order = self.order();
        if order.is_empty() || fs::is_home_page(&self.current) {
            return;
        }
        let last = order.len() - 1;
        let current = self
            .selection
            .lead()
            .and_then(|lead| order.iter().position(|path| path == lead));
        let row = match current {
            Some(row) => row.saturating_add_signed(step).min(last),
            // With nothing selected Home and End still go to their end.
            None if step < 0 && step != -super::keys::TO_END => last,
            None if step == super::keys::TO_END => last,
            None => 0,
        };
        let paths: Vec<_> = order.iter().map(PathBuf::as_path).collect();
        if extend {
            self.selection.extend_to(&paths, &order[row], false);
        } else {
            self.selection.select(&order[row]);
        }
        self.focus_later(context);
    }
}

/// What a context menu is about: one selected item.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub folder: bool,
    pub archive: bool,
}

impl Command {
    /// Whether the command makes sense for the selected items.
    pub fn applies(self, targets: &[Target]) -> bool {
        use Command::*;
        match self {
            OpenInNewTab | Terminal | Pin => targets.iter().any(|t| t.folder),
            Extract => targets.iter().any(|t| t.archive),
            _ => true,
        }
    }
}

impl FileManager {
    /// What the selection is, for the context menu.
    pub(super) fn selection_targets(&self) -> Vec<Target> {
        self.selected()
            .iter()
            .map(|path| {
                let entry = self.entries.iter().find(|entry| entry.path == *path);
                Target {
                    folder: entry.is_some_and(|entry| entry.is_dir),
                    archive: crate::ops::is_archive(path),
                }
            })
            .collect()
    }
}
