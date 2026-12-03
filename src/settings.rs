//! User preferences, stored as JSON.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::fs::{self, DateStyle, NameOrder, STARTUP_WAIT, SizeUnits, SortKey};
use crate::terminal::TerminalChoice;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum StartFolder {
    #[default]
    Home,
    LastVisited,
    PreviousTabs,
    Custom,
}

/// What happens when a copied or moved name is taken. Replacing is never automatic.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ConflictChoice {
    #[default]
    Ask,
    KeepBoth,
    Skip,
}

/// The colour of buttons, selection marks and folders.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Accent {
    #[default]
    Blue,
    Purple,
    Green,
    Orange,
    Pink,
}

/// Which names the filter box keeps.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum FilterMatch {
    #[default]
    Anywhere,
    Start,
}

/// Where a new tab begins.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum NewTabFolder {
    #[default]
    Current,
    Home,
}

/// How the items of a folder are shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Details,
    List,
    Grid,
    /// Columns: the folder, then the children of each selected folder.
    Miller,
}

/// What Backspace does in the file list.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum BackspaceKey {
    #[default]
    Up,
    Back,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
// Missing fields take their default, so older files keep loading.
#[serde(default)]
pub struct Settings {
    /// Named search texts, parsed again when run.
    pub saved_searches: crate::search::SavedSearches,
    pub theme: ThemeChoice,
    pub show_sidebar: bool,
    pub show_details: bool,
    pub show_hidden: bool,
    pub confirm_trash: bool,
    pub show_modified: bool,
    pub show_size: bool,
    pub sort_key: SortKey,
    pub ascending: bool,
    pub start_folder: StartFolder,
    pub last_folder: Option<PathBuf>,
    pub custom_folder: String,
    pub open_tabs: Vec<PathBuf>,
    /// Folders kept in the sidebar.
    pub pinned: Vec<PathBuf>,
    pub show_recent: bool,
    pub recent_limit: usize,
    pub accent: Accent,
    /// In pixels.
    pub text_size: u32,
    pub colored_icons: bool,
    pub show_places: bool,
    pub show_drives: bool,
    /// In pixels.
    pub sidebar_width: u32,
    /// In pixels.
    pub details_width: u32,
    pub show_preview: bool,
    pub date_style: DateStyle,
    pub quote_paths: bool,
    pub striped_rows: bool,
    pub toolbar_actions: bool,
    pub new_tab_folder: NewTabFolder,
    pub filter_match: FilterMatch,
    pub search_hidden: bool,
    /// Search skips .git, node_modules, target and system folders.
    pub search_skip_common: bool,
    /// Keep an index of folders for instant search.
    pub index_enabled: bool,
    /// Folders kept in the search index.
    pub indexed_roots: Vec<PathBuf>,
    pub auto_refresh: bool,
    pub auto_folder_sizes: bool,
    pub terminal: TerminalChoice,
    pub preview_lines: usize,
    pub remember_window: bool,
    /// Width and height in pixels.
    pub window_size: Option<(u32, u32)>,
    pub hidden_button: bool,
    pub close_buttons_always: bool,
    pub full_path_tabs: bool,
    pub middle_click: bool,
    pub backspace: BackspaceKey,
    pub select_first: bool,
    pub address_suggestions: usize,
    pub forget_recent_at_start: bool,
    pub item_checkboxes: bool,
    pub play_audio: bool,
    /// In percent.
    pub audio_volume: u32,
    /// Visited folders, newest first.
    pub recent: Vec<PathBuf>,
    pub show_extensions: bool,
    pub show_system: bool,
    pub show_type: bool,
    pub show_created: bool,
    pub folders_first: bool,
    pub name_order: NameOrder,
    pub size_units: SizeUnits,
    pub relative_dates: bool,
    pub single_click: bool,
    pub compact_rows: bool,
    pub show_status_bar: bool,
    pub new_tab_at_end: bool,
    pub warn_extension_change: bool,
    pub conflict_choice: ConflictChoice,
    pub search_limit: usize,
    pub content_limit_mb: u64,
    /// Extra shortcuts: the name of a command (as in `Command`) to its keys, such as
    /// `"Copy": "Ctrl+Shift+K"`. The default shortcuts keep working.
    pub custom_shortcuts: BTreeMap<String, String>,
    /// The context menu lists only the commands that apply to what was clicked.
    pub adaptive_menu: bool,
    /// The view of every folder without its own choice.
    pub view_mode: ViewMode,
    /// The order of the detail columns, by key (see `COLUMN_KEYS`).
    pub column_order: Vec<String>,
    /// In pixels, of the detail columns with a fixed width, by key. Name takes the rest.
    pub column_widths: BTreeMap<String, u32>,
}

/// The keys of the detail columns, in their default order.
pub const COLUMN_KEYS: [&str; 5] = ["name", "type", "created", "modified", "size"];

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            saved_searches: Default::default(),
            show_sidebar: true,
            show_details: false,
            show_hidden: false,
            confirm_trash: true,
            show_modified: true,
            show_size: true,
            sort_key: SortKey::Name,
            ascending: true,
            start_folder: StartFolder::Home,
            last_folder: None,
            custom_folder: String::new(),
            open_tabs: Vec::new(),
            pinned: Vec::new(),
            show_recent: true,
            recent_limit: 8,
            accent: Accent::Blue,
            text_size: 16,
            colored_icons: true,
            show_places: true,
            show_drives: true,
            sidebar_width: 220,
            details_width: 300,
            show_preview: true,
            date_style: DateStyle::Iso,
            quote_paths: false,
            striped_rows: false,
            toolbar_actions: true,
            new_tab_folder: NewTabFolder::Current,
            filter_match: FilterMatch::Anywhere,
            search_hidden: false,
            search_skip_common: true,
            index_enabled: false,
            indexed_roots: Vec::new(),
            auto_refresh: true,
            auto_folder_sizes: false,
            terminal: TerminalChoice::Automatic,
            preview_lines: 200,
            remember_window: false,
            window_size: None,
            hidden_button: true,
            close_buttons_always: false,
            full_path_tabs: false,
            middle_click: true,
            backspace: BackspaceKey::Up,
            select_first: false,
            address_suggestions: 8,
            forget_recent_at_start: false,
            item_checkboxes: true,
            play_audio: true,
            audio_volume: 80,
            recent: Vec::new(),
            show_extensions: true,
            show_system: false,
            show_type: false,
            show_created: false,
            folders_first: true,
            name_order: NameOrder::Natural,
            size_units: SizeUnits::Binary,
            relative_dates: false,
            single_click: false,
            compact_rows: false,
            show_status_bar: true,
            new_tab_at_end: false,
            warn_extension_change: true,
            conflict_choice: ConflictChoice::Ask,
            search_limit: 5000,
            content_limit_mb: 10,
            custom_shortcuts: BTreeMap::new(),
            adaptive_menu: true,
            view_mode: ViewMode::Details,
            column_order: COLUMN_KEYS.map(String::from).to_vec(),
            column_widths: [
                ("type", 110),
                ("created", 150),
                ("modified", 150),
                ("size", 100),
            ]
            .map(|(key, width)| (key.to_string(), width))
            .into(),
        }
    }
}

impl Settings {
    /// What happens to the loaded settings when the application starts.
    fn start_session(&mut self) {
        if self.forget_recent_at_start {
            self.recent.clear();
        }
    }

    /// The default preferences. What the user collected, such as pins and open
    /// tabs, is kept.
    pub fn restore_defaults(&mut self) {
        let kept = std::mem::take(self);
        self.pinned = kept.pinned;
        self.recent = kept.recent;
        self.last_folder = kept.last_folder;
        self.open_tabs = kept.open_tabs;
        self.custom_folder = kept.custom_folder;
        self.window_size = kept.window_size;
        self.indexed_roots = kept.indexed_roots;
    }

    /// Puts a visited folder at the front of the recent ones, if they are kept.
    pub fn visit(&mut self, folder: &Path) {
        if self.show_recent && !fs::is_home_page(folder) {
            self.recent.retain(|recent| recent != folder);
            self.recent.insert(0, folder.to_path_buf());
            self.recent.truncate(self.recent_limit);
        }
    }

    /// The saved settings, or the defaults if the file is missing or unreadable.
    fn load(file: &Path) -> Self {
        std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, file: &Path) -> Result<()> {
        let directory = file.parent().context("The settings path has no folder")?;
        std::fs::create_dir_all(directory)?;
        // Write aside and rename, so a crash cannot leave a truncated file.
        let temporary = file.with_extension("tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, file)?;
        Ok(())
    }

    /// The folder to show at startup.
    pub fn start_path(&self) -> PathBuf {
        let chosen = match self.start_folder {
            StartFolder::Home => None,
            StartFolder::LastVisited | StartFolder::PreviousTabs => self.last_folder.clone(),
            StartFolder::Custom => Some(PathBuf::from(self.custom_folder.trim())),
        };
        // Without a folder that exists, the start page.
        chosen
            .and_then(|path| fs::existing_folders(vec![path], STARTUP_WAIT).pop())
            .unwrap_or_default()
    }
}

/// Saves on its own thread, in order, keeping only the newest of a burst.
struct Writer {
    changes: mpsc::Sender<Settings>,
    thread: JoinHandle<()>,
}

impl Writer {
    fn start(file: PathBuf) -> Self {
        let (changes, incoming) = mpsc::channel::<Settings>();
        let thread = std::thread::spawn(move || {
            while let Ok(mut settings) = incoming.recv() {
                while let Ok(newer) = incoming.try_recv() {
                    settings = newer;
                }
                if let Err(error) = settings.save(&file) {
                    eprintln!("Cannot save the settings: {error:#}");
                }
            }
        });
        Self { changes, thread }
    }

    /// Waits until everything sent is on disk.
    fn finish(self) {
        drop(self.changes);
        self.thread.join().ok();
    }
}

/// The preferences in memory, written to disk after every change.
pub struct Store {
    settings: Settings,
    /// `None` keeps the settings in memory only.
    writer: Option<Writer>,
}

impl Store {
    pub fn open(file: Option<PathBuf>) -> Self {
        let mut settings = file.as_deref().map(Settings::load).unwrap_or_default();
        settings.start_session();
        let writer = file.map(Writer::start);
        Self { settings, writer }
    }

    pub fn get(&self) -> &Settings {
        &self.settings
    }

    /// Applies a change and saves it.
    pub fn update(&mut self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.settings.clone();
        change(&mut settings);
        if settings == self.settings {
            return;
        }
        self.settings = settings;
        if let Some(writer) = &self.writer {
            writer.changes.send(self.settings.clone()).ok();
        }
    }
}

impl Drop for Store {
    /// The last change must reach the disk before the process ends.
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() {
            writer.finish();
        }
    }
}

pub fn default_file() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("filemanager-rust")
            .join("settings.json"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_modes_survive_a_round_trip() {
        for mode in [
            ViewMode::Details,
            ViewMode::List,
            ViewMode::Grid,
            ViewMode::Miller,
        ] {
            let settings = Settings {
                view_mode: mode,
                ..Settings::default()
            };
            let text = serde_json::to_string(&settings).unwrap();
            let loaded: Settings = serde_json::from_str(&text).unwrap();
            assert_eq!(loaded, settings);
        }
        let old: Settings = serde_json::from_str(r#"{"view_mode":"List"}"#).unwrap();
        assert_eq!(old.view_mode, ViewMode::List);
        let bad: Result<Settings, _> = serde_json::from_str(r#"{"view_mode":"Bogus"}"#);
        assert!(bad.is_err());
    }

    #[test]
    fn column_order_and_widths_survive_a_round_trip() {
        let defaults = Settings::default();
        assert_eq!(defaults.column_order, COLUMN_KEYS);
        assert_eq!(defaults.column_widths["type"], 110);
        assert_eq!(defaults.column_widths["created"], 150);
        assert_eq!(defaults.column_widths["modified"], 150);
        assert_eq!(defaults.column_widths["size"], 100);
        assert!(!defaults.column_widths.contains_key("name"));

        let mut settings = Settings {
            column_order: vec!["size".into(), "name".into()],
            ..Settings::default()
        };
        settings.column_widths.insert("size".into(), 240);
        let text = serde_json::to_string(&settings).unwrap();
        let loaded: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.column_order, ["size", "name"]);
        assert_eq!(loaded.column_widths["size"], 240);

        // Files from before the fields existed get the defaults.
        let old: Settings = serde_json::from_str(r#"{"show_hidden":true}"#).unwrap();
        assert_eq!(old.column_order, COLUMN_KEYS);
        assert_eq!(old.column_widths, defaults.column_widths);
    }

    #[test]
    fn recent_folders_can_be_forgotten_at_startup() {
        let mut settings = Settings {
            recent: vec![PathBuf::from("a")],
            ..Settings::default()
        };
        settings.start_session();
        assert_eq!(settings.recent.len(), 1);
        settings.forget_recent_at_start = true;
        settings.start_session();
        assert!(settings.recent.is_empty());
    }

    #[test]
    fn custom_shortcuts_survive_a_json_round_trip() {
        let mut settings = Settings::default();
        settings
            .custom_shortcuts
            .insert("Copy".into(), "Ctrl+Shift+K".into());
        settings.adaptive_menu = false;
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, settings);
        assert_eq!(back.custom_shortcuts["Copy"], "Ctrl+Shift+K");
        // Files from before the field existed still load, with the defaults.
        let old: Settings = serde_json::from_str(r#"{"show_hidden":true}"#).unwrap();
        assert!(old.custom_shortcuts.is_empty());
        assert!(old.adaptive_menu);
    }

    #[test]
    fn settings_survive_a_round_trip_and_bad_files() {
        let folder =
            std::env::temp_dir().join(format!("filemanager-settings-{}", std::process::id()));
        let file = folder.join("settings.json");
        assert_eq!(Settings::load(&file), Settings::default());

        let settings = Settings {
            theme: ThemeChoice::Dark,
            show_hidden: true,
            ..Settings::default()
        };
        settings.save(&file).unwrap();
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file), settings);

        std::fs::write(&file, r#"{"theme":"Light"}"#).unwrap();
        assert_eq!(Settings::load(&file).theme, ThemeChoice::Light);
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());

        let writer = Writer::start(file.clone());
        for limit in [1, 2, 3] {
            let changed = Settings {
                search_limit: limit,
                ..Settings::default()
            };
            writer.changes.send(changed).unwrap();
        }
        writer.finish();
        assert_eq!(Settings::load(&file).search_limit, 3);

        std::fs::remove_dir_all(folder).ok();
    }
}
