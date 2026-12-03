//! The state the window starts with.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use windows_reactor::*;

use super::focus::next_key;
use super::jobs::listen;
use super::tabs::Tab;
use super::tools::Sizes;
use super::{FileManager, Message, keys, view};
use crate::audio::Audio;
use crate::clipboard::FileClipboard;
use crate::fs;
use crate::library::Library;
use crate::ops::Queue;
use crate::settings::{self, StartFolder, Store};
use crate::undo::SystemTrash;

impl FileManager {
    /// The window opened on `input`, or as the settings say.
    pub(super) fn init(input: &Option<PathBuf>, context: &ComponentContext<Self>) -> Self {
        let store = Store::open(settings::default_file());
        let saved = store.get();
        // Read now: the window overwrites the saved session.
        let previous = (input.is_none() && saved.start_folder == StartFolder::PreviousTabs)
            .then(|| fs::existing_folders(saved.open_tabs.clone(), fs::STARTUP_WAIT))
            .filter(|folders| !folders.is_empty());
        let current = input.clone().unwrap_or_else(|| saved.start_path());
        let folders = previous.unwrap_or_else(|| vec![current.clone()]);
        let active_tab = folders
            .iter()
            .position(|path| *path == current)
            .unwrap_or(0);
        let tabs: Vec<Tab> = folders.into_iter().map(Tab::new).collect();
        let current = tabs[active_tab].current.clone();
        let (queue, events) = Queue::new(Box::new(SystemTrash));
        listen(events, context);
        let library_file = crate::library::default_file();
        let (library, library_warning) = match &library_file {
            Some(file) => Library::load_or_recover(file),
            None => (Library::default(), None),
        };
        let drives = fs::drives();
        let all = drives.clone();
        context.spawn_background(move |_| Message::DrivesReady(fs::ready_drives(all)));
        let start_size = store
            .get()
            .window_size
            .filter(|_| store.get().remember_window)
            .map_or(view::WINDOW_SIZE, |(width, height)| {
                (
                    f64::from(width.clamp(720, 7680)),
                    f64::from(height.clamp(420, 4320)),
                )
            });
        let pressed = Arc::new(std::sync::Mutex::new(keys::listen()));
        next_key(pressed, context);
        let mut this = Self {
            store,
            current,
            back: Vec::new(),
            forward: Vec::new(),
            entries: Arc::default(),
            visible: Arc::default(),
            thumbs: HashMap::new(),
            column_drag: None,
            children: HashMap::new(),
            elevated: HashMap::new(),
            revision: 0,
            generation: 0,
            selection: Arc::default(),
            hovered: None,
            last_press: None,
            address: String::new(),
            filter: String::new(),
            loading: false,
            error: library_warning,
            library,
            library_file,
            remote_text: String::new(),
            remote_name: String::new(),
            remote_listing: String::new(),
            remote: None,
            remote_cancel: None,
            bin_items: Vec::new(),
            bin_filter: String::new(),
            search_name: String::new(),
            draft_tags: String::new(),
            draft_comment: String::new(),
            places: fs::user_places(),
            drives,
            naming: None,
            confirm: None,
            conflict: None,
            clipboard: FileClipboard::system(),
            queue,
            jobs: Vec::new(),
            ticking: false,
            can_undo: false,
            can_redo: false,
            width: start_size.0,
            system_dark: false,
            tabs,
            active_tab,
            path_editing: false,
            settings_open: false,
            settings_section: 0,
            settings_query: String::new(),
            collapsed: HashSet::new(),
            drive_info: HashMap::new(),
            search: None,
            pane: None,
            height: start_size.1,
            start_size,
            menu: None,
            menu_target: None,
            command_palette: None,
            batch: None,
            audio: Audio::system(),
            audio_ticking: false,
            sizes: Sizes::default(),
            watch: None,
            watch_generation: 0,
            suggestions: Vec::new(),
            closed: Vec::new(),
            press_origin: None,
            collapse: None,
            dragging: Vec::new(),
            over: Vec::new(),
            warned: None,
            focus_search: false,
            answered: 0,
            row_focus: ElementRef::new(),
            window_focus: ElementRef::new(),
            name_field: ElementRef::new(),
            path_field: ElementRef::new(),
            search_field: ElementRef::new(),
            palette_field: ElementRef::new(),
            batch_field: ElementRef::new(),
            index: None,
            index_ticking: false,
        };
        this.apply_index(context);
        this.show_tab(active_tab, context);
        this
    }
}
