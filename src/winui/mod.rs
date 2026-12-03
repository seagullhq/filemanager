//! The WinUI 3 window: state and messages. `view` builds what is shown.

mod commands;
mod details_view;
mod drop;
mod features;
mod grid_view;
mod home;
mod icons;
mod keys;
mod list;
use list::columns;
mod miller_view;
mod overlays;
mod panels;
mod search_saved;
mod settings_view;
mod sidebar;
mod tabs;
mod theme;
mod tools;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use windows_reactor::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};

use self::commands::Command;
use self::overlays::{ContextMenu, Palette};
use self::panels::{Batches, Pane, Search};
use self::tabs::Tab;
use self::tools::{AudioAction, Batch, BatchField, Changes, Counted, Sizes};
use crate::audio::Audio;
use crate::clipboard::FileClipboard;
use crate::details::Details;
use crate::fs::{self, DriveInfo, Entry, SortKey, SortOptions};
use crate::library::Library;
use crate::ops::{self, Answer, Control, Decision, Event, Job, JobId, Queue, Report};
use crate::remote::browse::Browser;
use crate::selection::Selection;
use crate::settings::{self, ConflictChoice, Settings, StartFolder, Store};
use crate::terminal;
use crate::undo::SystemTrash;

/// Two presses on a row within this time open it.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// Time for the view to show a field before it is given the keyboard.
const FOCUS_DELAY: Duration = Duration::from_millis(80);
/// How often the progress of the jobs is redrawn.
const PROGRESS_TICK: Duration = Duration::from_millis(200);

pub enum Message {
    Back,
    Forward,
    Up,
    Refresh,
    Go(PathBuf),
    AddressChanged(String),
    SubmitAddress,
    FilterChanged(String),
    Loaded {
        generation: u64,
        result: Result<Vec<Entry>, String>,
    },
    DrivesReady(Vec<PathBuf>),
    Pressed(PathBuf, PointerEventInfo),
    /// The pointer entered a row.
    Hover(PathBuf),
    /// The pointer left a row.
    Unhover(PathBuf),
    Opened(Option<String>),
    SelectAll,
    ClearSelection,
    /// A press on a column header: `grip` is the right edge (resize), else a drag to reorder.
    ColumnPress {
        key: &'static str,
        sort: SortKey,
        x: f64,
        grip: bool,
    },
    ColumnOver(&'static str),
    ColumnMove(f64),
    ColumnRelease,
    NewFolder,
    NewFile,
    Rename,
    NameChanged(String),
    ConfirmName,
    CancelName,
    Copy {
        cut: bool,
    },
    ClipboardWritten(Option<String>),
    Paste,
    Pasted(Option<(Vec<PathBuf>, bool)>),
    Trash,
    AskDelete,
    DialogClosed(ContentDialogResult),
    Undo,
    Redo,
    Queue(Option<(Event, UnboundedReceiver<Event>)>),
    Tick,
    Answer(Option<Decision>),
    TogglePause(JobId),
    Cancel(JobId),
    DismissError,
    Resized(WindowSize),
    ColorScheme(ColorScheme),
    NewTab,
    SwitchTab(usize),
    CloseTab(usize),
    EditPath(bool),
    ToggleSettings,
    SettingsSection(usize),
    SettingsQuery(String),
    /// Opens or closes a section of the sidebar.
    ToggleSection(&'static str),
    /// A change made on the settings page or by a view toggle.
    Change(Box<dyn FnOnce(&mut Settings) + Send>),
    DriveInfo(PathBuf, Option<DriveInfo>),
    /// Adds the current folder to the indexed folders.
    IndexAddCurrent,
    IndexRemove(PathBuf),
    /// Indexes every indexed folder again from scratch.
    IndexRebuild,
    /// Re-renders the index status while indexing runs.
    IndexTick,
    Search,
    EndSearch,
    Found(u64, Option<(Vec<crate::search::Hit>, Batches)>),
    DetailsLoaded(PathBuf, Result<Details, String>),
    FolderSized(PathBuf, Option<(u64, u64)>),
    Checksum(PathBuf, String),
    ComputeChecksum,
    TogglePin,
    OpenTerminal,
    Compress,
    Extract,
    Key(
        keys::Key,
        Arc<std::sync::Mutex<std::sync::mpsc::Receiver<keys::Key>>>,
    ),
    /// A right press on a row, or beside the rows.
    RowMenu(PathBuf, PointerEventInfo),
    ListMenu(PointerEventInfo),
    SidebarMenu(Vec<Option<Command>>, PathBuf, PointerEventInfo),
    MenuRun(Command),
    PaletteRun(Command),
    PaletteText(String),
    CloseOverlay,
    Run(Command),
    /// Moves the keyboard to the field or row that was just shown.
    Focus,
    Released(PathBuf),
    Moved(PointerEventInfo),
    Dropped(Vec<PathBuf>, PathBuf),
    Dragged(Option<String>),
    /// Result of a shell action (Open with, eject).
    Shell(Option<String>),
    /// A result shown in a dialog.
    Show(features::Panel),
    RemoteText(String),
    RemoteName(String),
    /// A server job finished: the browser comes back, with a message if any.
    RemoteDone(Option<Browser>, String),
    RemoteUp,
    RemoteDownload,
    RemoteUpload,
    RemoteClose,
    RemoteMake,
    RemoteDelete,
    RemoteRename,
    RemoteCancel,
    AskSaveSearch,
    SetFolderView(Option<crate::settings::ViewMode>),
    Thumbnails(Vec<(PathBuf, Vec<u8>)>),
    Children(Vec<(PathBuf, Vec<Entry>)>),
    AskSavedSearch,
    SearchName(String),
    AskRemote,
    AskSecure,
    RecycleBin,
    BinFilter(String),
    BinLoaded(Result<Vec<crate::shell::recycle::BinItem>, String>),
    Permissions,
    Compare,
    Preview,
    LibraryInfo,
    CompareBoth,
    Bookmark,
    /// Text of the tag editor: true for tags, false for the comment.
    Draft(bool, String),
    OpenWith,
    Eject,
    Drag(isize, drop::Pointer),
    /// The pointer entered or left a folder that takes drops.
    Over(PathBuf, bool),
    BatchEdit(BatchField, String),
    ApplyBatch,
    Audio(AudioAction),
    AudioTick,
    OpenOutside(PathBuf),
    Sized(u64, Option<((PathBuf, u64), Counted)>),
    Watching(u64, Option<(notify::RecommendedWatcher, Changes)>),
    Changed(u64, Option<Changes>),
    Suggestions(String, Vec<PathBuf>),
    /// Asks before a setting takes a value that can lose data.
    Ask(settings_view::Risk),
}

/// A name being typed for a new or renamed item.
#[derive(Clone)]
pub enum Naming {
    Folder,
    File,
    Rename(PathBuf),
    /// A glob whose matches are selected.
    Select,
}

/// A question that blocks the window until it is answered.
pub enum Confirm {
    Trash(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    Setting(settings_view::Risk),
    Secure(Vec<PathBuf>),
    Recycle,
    /// Saved search: the name box, run with its button.
    SavedSearch,
    Remote,
    Panel(features::Panel),
    Library(PathBuf),
}

pub struct ActiveJob {
    id: JobId,
    label: &'static str,
    control: Arc<Control>,
}

pub struct FileManager {
    store: Store,
    current: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    /// Every entry of `current`, sorted.
    entries: Arc<Vec<Entry>>,
    /// Indices into `entries` that pass the name and hidden filters.
    visible: Vec<usize>,
    /// Changes whenever the rows change, for the virtualized list.
    revision: u64,
    /// Results of older directory loads are ignored.
    generation: u64,
    selection: Selection,
    /// The row under the pointer.
    hovered: Option<PathBuf>,
    last_press: Option<(PathBuf, Instant)>,
    address: String,
    filter: String,
    loading: bool,
    error: Option<String>,
    places: Vec<(&'static str, PathBuf)>,
    drives: Vec<PathBuf>,
    naming: Option<(Naming, String)>,
    confirm: Option<Confirm>,
    conflict: Option<(String, Sender<Option<Answer>>)>,
    clipboard: FileClipboard,
    queue: Queue,
    /// Jobs that run or wait, oldest first.
    jobs: Vec<ActiveJob>,
    ticking: bool,
    can_undo: bool,
    can_redo: bool,
    /// The window width, which sizes the rows of the list.
    width: f64,
    /// Whether Windows uses dark colours.
    system_dark: bool,
    tabs: Vec<Tab>,
    /// The slot of the active tab is unused.
    active_tab: usize,
    path_editing: bool,
    settings_open: bool,
    /// The group shown on the settings page, and what its search field holds.
    settings_section: usize,
    settings_query: String,
    /// The closed sections of the sidebar.
    collapsed: HashSet<&'static str>,
    drive_info: HashMap<PathBuf, DriveInfo>,
    search: Option<Search>,
    pane: Option<Pane>,
    height: f64,
    /// The size the window opens with.
    start_size: (f64, f64),
    menu: Option<ContextMenu>,
    /// The sidebar folder the menu is about.
    menu_target: Option<PathBuf>,
    command_palette: Option<Palette>,
    batch: Option<Batch>,
    audio: Audio,
    audio_ticking: bool,
    sizes: Sizes,
    watch: Option<notify::RecommendedWatcher>,
    watch_generation: u64,
    suggestions: Vec<PathBuf>,
    /// Closed tabs, the latest last.
    closed: Vec<Tab>,
    /// Where the pointer was pressed on a selected row, which can start a drag.
    press_origin: Option<(f64, f64)>,
    /// A row of a larger selection that is selected alone if released in place.
    collapse: Option<PathBuf>,
    /// What is being dragged out of the window.
    dragging: Vec<PathBuf>,
    library: Library,
    library_file: Option<PathBuf>,
    remote_text: String,
    remote_name: String,
    remote_listing: String,
    remote: Option<Browser>,
    remote_cancel: Option<crate::remote::CancelToken>,
    bin_items: Vec<crate::shell::recycle::BinItem>,
    bin_filter: String,
    search_name: String,
    thumbs: HashMap<PathBuf, Vec<u8>>,
    column_drag: Option<list::ColumnDrag>,
    children: HashMap<PathBuf, Vec<Entry>>,
    elevated: HashMap<JobId, Vec<crate::system::job::Op>>,
    draft_tags: String,
    draft_comment: String,
    /// The folders that take drops under the pointer.
    over: Vec<PathBuf>,
    /// The new name that was warned about, which a second confirmation accepts.
    warned: Option<String>,
    focus_search: bool,
    /// Counts the answered questions.
    answered: u64,
    /// Holds the keyboard on the selected row.
    row_focus: ElementRef<Button>,
    /// Holds the keyboard while no row can.
    window_focus: ElementRef<Button>,
    name_field: ElementRef<TextBox>,
    path_field: ElementRef<TextBox>,
    search_field: ElementRef<TextBox>,
    palette_field: ElementRef<TextBox>,
    batch_field: ElementRef<TextBox>,
    /// The background index, when indexing is on.
    index: Option<crate::index::service::IndexService>,
    /// Whether an `IndexTick` is scheduled.
    index_ticking: bool,
}

impl FileManager {
    /// Starts, updates or stops the index to match the settings.
    fn apply_index(&mut self, context: &ComponentContext<Self>) {
        let settings = self.store.get();
        if !settings.index_enabled {
            self.index = None;
            return;
        }
        let options = crate::index::Options {
            content_bytes: settings.content_limit_mb << 20,
            include_hidden: settings.show_hidden || settings.search_hidden,
            include_system: settings.show_system,
            skip_common: settings.search_skip_common,
        };
        let roots = settings.indexed_roots.clone();
        match &self.index {
            Some(index) => {
                index.set_options(options);
                index.set_roots(roots);
            }
            None => {
                self.index = Some(crate::index::service::IndexService::start(roots, options));
            }
        }
        self.tick_index(context);
    }

    /// Schedules a status refresh while any indexed folder is not ready.
    fn tick_index(&mut self, context: &ComponentContext<Self>) {
        let Some(index) = &self.index else { return };
        if self.index_ticking {
            return;
        }
        let status = index.status();
        let busy = status.pending > 0
            || status.roots.len() < self.store.get().indexed_roots.len()
            || status.roots.iter().any(|(_, state)| {
                !matches!(
                    state,
                    crate::index::RootState::Ready | crate::index::RootState::Failed(_)
                )
            });
        if busy {
            self.index_ticking = true;
            context.spawn_background(move |_| {
                std::thread::sleep(Duration::from_secs(1));
                Message::IndexTick
            });
        }
    }

    /// One line about the index for the settings page.
    pub(super) fn index_status_text(&self) -> String {
        use crate::index::RootState;
        let Some(index) = &self.index else {
            return "Index off".into();
        };
        let status = index.status();
        for (root, state) in &status.roots {
            match state {
                RootState::Crawling { done } => {
                    return format!("Indexing {}… {done} items", root.display());
                }
                RootState::Reconciling { done } => {
                    return format!("Updating {}… {done} items", root.display());
                }
                _ => {}
            }
        }
        if let Some((root, RootState::Failed(error))) = status
            .roots
            .iter()
            .find(|(_, state)| matches!(state, RootState::Failed(_)))
        {
            return format!("Indexing {} failed: {error}", root.display());
        }
        match status.roots.len() {
            0 => "Index on: no folders".into(),
            1 => "Index ready: 1 folder".into(),
            n => format!("Index ready: {n} folders"),
        }
    }
}

/// Waits for the next event of the job queue off the UI thread.
fn listen(mut events: UnboundedReceiver<Event>, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| {
        let event = futures::executor::block_on(events.next());
        Message::Queue(event.map(|event| (event, events)))
    });
}

/// Waits for the next key off the UI thread and tells whether it was typed.
fn next_key(
    pressed: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<keys::Key>>>,
    context: &ComponentContext<FileManager>,
) {
    context.spawn_background(move |_| {
        let key = pressed.lock().ok().and_then(|keys| keys.recv().ok());
        match key {
            Some(mut key) => {
                key.typing = keys::typing();
                Message::Key(key, pressed)
            }
            // The window is closing.
            None => Message::Tick,
        }
    });
}

fn key_down(key: u16) -> bool {
    // SAFETY: reads the keyboard state of the calling thread; any key code is valid.
    unsafe { GetKeyState(key.into()) < 0 }
}

impl Component for FileManager {
    /// The folder given on the command line.
    type Input = Option<PathBuf>;
    type Message = Message;

    fn create(input: &Self::Input, context: &ComponentContext<Self>) -> Self {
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
            visible: Vec::new(),
            thumbs: HashMap::new(),
            column_drag: None,
            children: HashMap::new(),
            elevated: HashMap::new(),
            revision: 0,
            generation: 0,
            selection: Selection::default(),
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

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        self.handle(message, context);
        self.sync_details(context);
    }

    fn view(&self, _input: &Self::Input, context: &mut ViewContext<Self>) -> View {
        self.render(context)
    }
}

impl FileManager {
    fn handle(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::Back => {
                if let Some(path) = self.back.pop() {
                    self.forward
                        .push(std::mem::replace(&mut self.current, path));
                    self.show_current(context);
                }
            }
            Message::Forward => {
                if let Some(path) = self.forward.pop() {
                    self.back.push(std::mem::replace(&mut self.current, path));
                    self.show_current(context);
                }
            }
            // Above the root of a drive is the start page.
            Message::Up => {
                if !fs::is_home_page(&self.current) {
                    let parent = self.current.parent().map(Path::to_path_buf);
                    self.navigate(parent.unwrap_or_default(), context);
                }
            }
            Message::Refresh => {
                self.sizes.forget();
                self.error = None;
                self.search = None;
                self.reload(context);
            }
            Message::Go(path) => self.navigate(path, context),
            Message::AddressChanged(text) => {
                if self.address != text {
                    self.address = text;
                    self.update_suggestions(context);
                }
            }
            Message::SubmitAddress => {
                let path = PathBuf::from(self.address.trim());
                self.path_editing = false;
                self.open(path, context);
            }
            Message::FilterChanged(text) => {
                if self.filter != text {
                    self.filter = text;
                    // Editing the text goes back to filtering the folder.
                    if self.search.as_ref().is_some_and(|s| s.text != self.filter) {
                        self.end_search(context);
                    }
                    self.apply_filter();
                }
            }
            Message::Loaded { generation, result } => {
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
                        self.selection.select(&first);
                    }
                    if settings.auto_folder_sizes && self.search.is_none() {
                        self.compute_folder_sizes(context);
                    }
                }
            }
            Message::DrivesReady(drives) => {
                self.drives = drives;
                self.load_drive_info(context);
                if self.drives_shown() {
                    self.reload(context);
                }
            }
            Message::Pressed(path, pointer) => {
                self.press(path, pointer, context);
                self.load_children(context);
            }
            Message::Hover(path) => self.hovered = Some(path),
            // The next row may report its entry first.
            Message::Unhover(path) => {
                if self.hovered.as_ref() == Some(&path) {
                    self.hovered = None;
                }
            }
            Message::ClipboardWritten(Some(error)) => {
                // What did not reach the clipboard must not look cut.
                self.clipboard.forget();
                self.error = Some(error);
            }
            Message::Opened(error) | Message::ClipboardWritten(error) => {
                if error.is_some() {
                    self.error = error;
                }
            }
            Message::SelectAll => {
                let order: Vec<&Path> = self
                    .visible
                    .iter()
                    .map(|&index| self.entries[index].path.as_path())
                    .collect();
                self.selection.select_all(&order);
            }
            Message::ClearSelection => self.selection.clear(),
            Message::ColumnPress { key, sort, x, grip } => {
                let start_width = columns::width_of(&self.store.get().column_widths, key);
                self.column_drag = Some(list::ColumnDrag {
                    key,
                    sort,
                    start_x: x,
                    start_width,
                    grip,
                    over: None,
                    moved: false,
                });
            }
            Message::ColumnOver(key) => {
                if let Some(drag) = self.column_drag.as_mut() {
                    drag.over = Some(key);
                }
            }
            Message::ColumnMove(x) => {
                if let Some(drag) = self.column_drag.as_mut() {
                    let delta = (x - drag.start_x).round() as i32;
                    if drag.grip {
                        let width = columns::resize(drag.start_width, delta);
                        let key = drag.key;
                        self.store.update(|s| {
                            s.column_widths.insert(key.to_string(), width);
                        });
                    } else if delta.abs() > 4 {
                        drag.moved = true;
                    }
                }
            }
            Message::ColumnRelease => {
                if let Some(drag) = self.column_drag.take() {
                    if drag.grip {
                        // Resizing already saved the width.
                    } else if drag.moved {
                        if let Some(over) = drag.over {
                            let order = columns::normalize(&self.store.get().column_order);
                            let from = order.iter().position(|k| k == drag.key);
                            let to = order.iter().position(|k| k == over);
                            if let (Some(from), Some(to)) = (from, to) {
                                let order = columns::move_column(&order, from, to);
                                self.store.update(|s| s.column_order = order);
                            }
                        }
                    } else {
                        self.store.update(|s| {
                            s.ascending = s.sort_key != drag.sort || !s.ascending;
                            s.sort_key = drag.sort;
                        });
                        self.resort();
                    }
                }
            }
            Message::NewFolder => self.run(Command::NewFolder, context),
            Message::NewFile => self.run(Command::NewFile, context),
            Message::Rename => self.run(Command::Rename, context),
            Message::NameChanged(text) => {
                if let Some((_, name)) = &mut self.naming {
                    *name = text;
                }
            }
            Message::ConfirmName => self.confirm_name(context),
            Message::CancelName => {
                self.naming = None;
                self.batch = None;
            }
            Message::Copy { cut } => {
                let paths = self.selected();
                if !paths.is_empty() {
                    let written = self.clipboard.write(paths, cut);
                    context.spawn_background(move |_| {
                        let result = futures::executor::block_on(written);
                        Message::ClipboardWritten(match result {
                            Ok(Err(error)) => Some(format!("{error:#}")),
                            _ => None,
                        })
                    });
                }
            }
            Message::Paste => {
                let read = self.clipboard.read();
                context.spawn_background(move |_| {
                    Message::Pasted(futures::executor::block_on(read).ok().flatten())
                });
            }
            Message::Pasted(files) => {
                if let Some((sources, cut)) = files
                    && !fs::is_home_page(&self.current)
                {
                    let into = self.current.clone();
                    if cut {
                        self.clipboard.finish_cut();
                        self.submit(Job::Move { sources, into }, context);
                    } else {
                        self.submit(Job::Copy { sources, into }, context);
                    }
                }
            }
            Message::Trash => {
                let paths = self.selected();
                if paths.is_empty() {
                } else if self.store.get().confirm_trash {
                    self.confirm = Some(Confirm::Trash(paths));
                } else {
                    self.submit(Job::Trash(paths), context);
                }
            }
            Message::AskDelete => {
                let paths = self.selected();
                if !paths.is_empty() {
                    self.confirm = Some(Confirm::Delete(paths));
                }
            }
            Message::DialogClosed(result) => {
                self.answered += 1;
                if let Some(confirm) = self.confirm.take()
                    // The first button, which has the keyboard, cancels.
                    && result == ContentDialogResult::Secondary
                {
                    match confirm {
                        Confirm::Trash(paths) => self.submit(Job::Trash(paths), context),
                        Confirm::Delete(paths) => self.submit(Job::Delete(paths), context),
                        Confirm::Secure(paths) => self.run_secure_delete(paths, context),
                        Confirm::Recycle => self.restore_matching(context),
                        Confirm::SavedSearch => {
                            let name = self.search_name.clone();
                            self.start_saved_search(&name, context);
                        }
                        Confirm::Remote => {
                            if self.remote.is_some() {
                                let name = self.remote_name.clone();
                                self.remote_run(context, move |b, _, _| {
                                    b.open(&name).map(|()| String::new())
                                });
                            } else {
                                self.connect_remote(context);
                            }
                        }
                        Confirm::Library(path) => self.save_library(&path),
                        Confirm::Panel(panel) => {
                            if let Some((_, action)) = panel.action {
                                self.answer_panel(action, context);
                            }
                        }
                        Confirm::Setting(risk) => {
                            self.handle(Message::Change(Box::new(risk.apply)), context);
                        }
                    }
                }
            }
            Message::Show(panel) => self.confirm = Some(Confirm::Panel(panel)),
            Message::RemoteText(text) => self.remote_text = text,
            Message::RemoteName(text) => self.remote_name = text,
            Message::RemoteDone(browser, message) => self.remote_done(browser, message),
            Message::RemoteUp => {
                self.remote_run(context, |b, _, _| b.up().map(|()| String::new()));
            }
            Message::RemoteDownload => {
                let name = self.remote_name.clone();
                let target = self.current.clone();
                self.remote_run(context, move |b, cancel, progress| {
                    let path = b.download(&name, &target, progress, cancel)?;
                    Ok(format!("Downloaded to {}", path.display()))
                });
            }
            Message::RemoteUpload => {
                let paths = self.selected();
                self.remote_run(context, move |b, cancel, progress| {
                    for path in &paths {
                        b.upload(path, progress, cancel)?;
                    }
                    Ok(format!("Uploaded {} item(s)", paths.len()))
                });
            }
            Message::RemoteClose => {
                self.remote = None;
                self.remote_listing.clear();
            }
            Message::RemoteCancel => {
                if let Some(cancel) = &self.remote_cancel {
                    cancel.cancel();
                    self.error = Some("Cancelling the transfer".into());
                }
            }
            Message::RemoteMake => {
                let name = self.remote_name.clone();
                self.remote_run(context, move |b, _, _| {
                    b.make_folder(&name).map(|()| format!("Created {name}"))
                });
            }
            Message::RemoteDelete => {
                let name = self.remote_name.clone();
                self.remote_run(context, move |b, _, _| {
                    b.delete(&name).map(|()| format!("Deleted {name}"))
                });
            }
            Message::RemoteRename => match self.remote_name.split_once(" > ") {
                Some((from, to)) => {
                    let (from, to) = (from.trim().to_string(), to.trim().to_string());
                    self.remote_run(context, move |b, _, _| {
                        b.rename(&from, &to).map(|()| format!("Renamed to {to}"))
                    });
                }
                None => self.error = Some("Type old name > new name in the Name field".into()),
            },
            Message::AskRemote => self.ask_remote(),
            Message::AskSecure => self.ask_secure_delete(),
            Message::RecycleBin => self.recycle_bin(context),
            Message::BinFilter(text) => self.bin_filter = text,
            Message::AskSaveSearch => {
                let name = self.filter.clone();
                self.save_search(&name);
            }
            Message::AskSavedSearch => self.confirm = Some(Confirm::SavedSearch),
            Message::SearchName(text) => self.search_name = text,
            Message::SetFolderView(mode) => {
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
            Message::Thumbnails(found) => self.thumbs.extend(found),
            Message::Children(found) => self.children.extend(found),
            Message::BinLoaded(result) => match result {
                Ok(items) => {
                    self.bin_items = items;
                    self.confirm = Some(Confirm::Recycle);
                }
                Err(error) => self.error = Some(error),
            },
            Message::Permissions => self.permissions_panel(context),
            Message::Compare => self.compare_panel(false, context),
            Message::CompareBoth => self.compare_panel(true, context),
            Message::Bookmark => self.toggle_bookmark(),
            Message::Draft(tags, text) => {
                if tags {
                    self.draft_tags = text;
                } else {
                    self.draft_comment = text;
                }
            }
            Message::Preview => self.preview_panel(context),
            Message::LibraryInfo => self.library_editor(),
            Message::Undo => self.submit(Job::Undo, context),
            Message::Redo => self.submit(Job::Redo, context),
            Message::Queue(next) => {
                if let Some((event, events)) = next {
                    self.queue_event(event, context);
                    listen(events, context);
                }
            }
            Message::Tick => {
                self.ticking = false;
                self.tick(context);
            }
            Message::Answer(decision) => self.answer(decision),
            Message::TogglePause(id) => {
                if let Some(job) = self.jobs.iter().find(|job| job.id == id) {
                    job.control.set_paused(!job.control.is_paused());
                }
            }
            Message::Cancel(id) => {
                if let Some(job) = self.jobs.iter().find(|job| job.id == id) {
                    job.control.cancel();
                }
                // Only the oldest job runs, so a pending question is its own.
                if self.jobs.first().is_some_and(|job| job.id == id) {
                    self.answer(None);
                }
            }
            Message::DismissError => self.error = None,
            Message::NewTab => {
                self.settings_open = false;
                self.new_tab(context);
            }
            Message::SwitchTab(index) => {
                self.settings_open = false;
                self.switch_tab(index, context);
            }
            Message::CloseTab(index) => self.close_tab(index, context),
            Message::EditPath(editing) => {
                self.path_editing = editing;
                self.address = self.current.display().to_string();
                self.suggestions.clear();
                if editing {
                    self.focus_later(context);
                }
            }
            Message::ToggleSection(title) => {
                if !self.collapsed.remove(title) {
                    self.collapsed.insert(title);
                }
            }
            Message::ToggleSettings => {
                self.settings_open = !self.settings_open;
                self.settings_query.clear();
            }
            Message::SettingsSection(index) => {
                self.settings_section = index;
                self.settings_query.clear();
            }
            Message::SettingsQuery(text) => self.settings_query = text,
            Message::Change(change) => {
                let watched = self.store.get().auto_refresh;
                self.store.update(change);
                self.apply_index(context);
                self.apply_folder_sizes();
                self.resort();
                if watched != self.store.get().auto_refresh {
                    self.watch_current(context);
                }
            }
            Message::DriveInfo(drive, info) => {
                match info {
                    Some(info) => self.drive_info.insert(drive, info),
                    None => self.drive_info.remove(&drive),
                };
            }
            Message::IndexAddCurrent => {
                let current = self.current.clone();
                if !fs::is_home_page(&current) && !self.store.get().indexed_roots.contains(&current)
                {
                    self.store.update(|s| s.indexed_roots.push(current));
                    self.apply_index(context);
                }
            }
            Message::IndexRemove(root) => {
                self.store
                    .update(|s| s.indexed_roots.retain(|known| *known != root));
                self.apply_index(context);
            }
            Message::IndexRebuild => {
                if let Some(index) = &self.index {
                    for root in self.store.get().indexed_roots.iter() {
                        index.rebuild(root.clone());
                    }
                }
                self.tick_index(context);
            }
            Message::IndexTick => {
                self.index_ticking = false;
                self.tick_index(context);
            }
            Message::Search => self.start_search(context),
            Message::EndSearch => {
                self.filter.clear();
                self.end_search(context);
            }
            Message::Found(generation, next) => self.found(generation, next, context),
            Message::DetailsLoaded(path, details) => {
                if let Some(pane) = self.pane_for(&path) {
                    pane.details = Some(details);
                }
            }
            Message::FolderSized(path, size) => {
                if let Some(pane) = self.pane_for(&path) {
                    pane.folder_size = size;
                }
            }
            Message::Checksum(path, sum) => {
                if let Some(pane) = self.pane_for(&path) {
                    pane.checksum = Some(sum);
                }
            }
            Message::ComputeChecksum => self.compute_checksum(context),
            Message::TogglePin => {
                self.toggle_pin(self.target_folder());
            }
            Message::OpenTerminal => {
                let folder = self.target_folder();
                if let Err(error) = terminal::open(&folder, self.store.get().terminal) {
                    self.error = Some(format!("{error:#}"));
                }
            }
            Message::Compress => {
                let sources = self.selected();
                if !sources.is_empty() {
                    let into = self.current.clone();
                    self.submit(Job::Compress { sources, into }, context);
                }
            }
            Message::Extract => {
                let archives: Vec<_> = self
                    .selected()
                    .into_iter()
                    .filter(|path| ops::is_archive(path))
                    .collect();
                if !archives.is_empty() {
                    let into = self.current.clone();
                    self.submit(Job::Extract { archives, into }, context);
                }
            }
            Message::ColorScheme(scheme) => {
                self.system_dark = scheme == ColorScheme::Dark;
                self.revision += 1;
            }
            Message::Key(key, pressed) => {
                next_key(pressed, context);
                self.key(key, context);
            }
            Message::RowMenu(path, pointer) => {
                // The menu acts on the selection if the row belongs to it.
                if !self.selection.contains(&path) {
                    self.selection.select(&path);
                }
                let targets = self.selection_targets();
                let adaptive = self.store.get().adaptive_menu;
                self.open_menu(overlays::row_menu(&targets, adaptive), pointer);
            }
            Message::ListMenu(pointer) => {
                // A press on a row already opened its menu.
                if pointer.is_right_button_pressed && self.menu.is_none() {
                    self.selection.clear();
                    self.open_menu(overlays::folder_menu(), pointer);
                }
            }
            Message::SidebarMenu(items, path, pointer) => {
                self.menu_target = Some(path);
                self.open_menu(items, pointer);
            }
            Message::MenuRun(command) => {
                self.menu = None;
                match self.menu_target.take() {
                    Some(path) => self.run_on(command, path, context),
                    None => self.run(command, context),
                }
            }
            Message::PaletteRun(command) => self.run_palette(Some(command), context),
            Message::PaletteText(text) => {
                if let Some(palette) = &mut self.command_palette
                    && palette.text != text
                {
                    palette.text = text;
                    palette.chosen = 0;
                }
            }
            Message::CloseOverlay => {
                self.menu = None;
                self.menu_target = None;
                self.command_palette = None;
            }
            Message::Run(command) => self.run(command, context),
            Message::Focus => self.focus_now(),
            Message::Released(path) => {
                self.press_origin = None;
                if self.collapse.take().is_some_and(|row| row == path) {
                    self.selection.select(&path);
                }
            }
            Message::Moved(pointer) => self.drag_moved(pointer, context),
            Message::Dropped(sources, into) => self.dropped(sources, into, context),
            Message::Drag(window, pointer) => self.drag_tick(window, pointer, context),
            Message::Over(folder, entered) => {
                self.over.retain(|path| *path != folder);
                if entered {
                    self.over.push(folder);
                }
            }
            Message::OpenWith => {
                let path = self.target_path();
                // SAFETY: reads the handle of the window of this thread.
                let owner =
                    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }
                        as isize;
                context.spawn_background(move |_| {
                    let error = crate::shell::open_with::show_dialog(Some(owner), &path)
                        .err()
                        .map(|error| format!("{error:#}"));
                    Message::Shell(error)
                });
            }
            Message::Eject => {
                let root = self
                    .current
                    .ancestors()
                    .last()
                    .unwrap_or(&self.current)
                    .to_path_buf();
                context.spawn_background(move |_| {
                    let error = if crate::shell::eject::is_ejectable(&root) {
                        crate::shell::eject::eject(&root)
                            .err()
                            .map(|error| format!("{error:#}"))
                    } else {
                        Some("This drive cannot be ejected".to_string())
                    };
                    Message::Shell(error)
                });
            }
            Message::Shell(error) => {
                if error.is_some() {
                    self.error = error;
                }
            }
            Message::Dragged(error) => {
                self.dragging.clear();
                if error.is_some() {
                    self.error = error;
                }
            }
            Message::BatchEdit(field, text) => self.edit_batch(field, text),
            Message::ApplyBatch => self.apply_batch_rename(context),
            Message::Audio(action) => self.control_audio(action, context),
            Message::AudioTick => {
                self.audio_ticking = false;
                if self.audio.state().path.is_some() {
                    self.tick_audio(context);
                }
            }
            Message::OpenOutside(path) => {
                self.audio.stop();
                open_outside(path, context);
            }
            Message::Sized(generation, next) => {
                if generation != self.sizes.generation {
                    return;
                }
                if let Some(((folder, bytes), sizes)) = next {
                    self.sizes.known.insert(folder, Some(bytes));
                    self.apply_folder_sizes();
                    self.resort();
                    tools::next_size(generation, sizes, context);
                }
            }
            Message::Watching(generation, watching) => {
                if generation == self.watch_generation
                    && let Some((watcher, changes)) = watching
                {
                    self.watch = Some(watcher);
                    tools::next_change(generation, changes, context);
                }
            }
            Message::Changed(generation, changes) => {
                if generation == self.watch_generation
                    && let Some(changes) = changes
                {
                    self.reload(context);
                    tools::next_change(generation, changes, context);
                }
            }
            Message::Suggestions(text, found) => {
                if text == self.address {
                    self.suggestions = found;
                }
            }
            Message::Ask(risk) => self.confirm = Some(Confirm::Setting(risk)),
            Message::Resized(size) => {
                if self.height != size.height || self.width != size.width {
                    self.height = size.height;
                    if self.store.get().remember_window {
                        let size = (size.width as u32, size.height as u32);
                        self.store.update(|s| s.window_size = Some(size));
                    }
                }
                if self.width != size.width {
                    self.width = size.width;
                    // The rows on screen are rebuilt with the new width.
                    self.revision += 1;
                }
            }
        }
    }

    fn navigate(&mut self, path: PathBuf, context: &ComponentContext<Self>) {
        if path != self.current {
            self.back.push(std::mem::replace(&mut self.current, path));
            self.forward.clear();
        }
        self.show_current(context);
    }

    /// Resets the inputs and selection, then loads the current folder.
    fn show_current(&mut self, context: &ComponentContext<Self>) {
        self.remember_session();
        self.settings_open = false;
        self.path_editing = false;
        self.search = None;
        self.pane = None;
        self.address = self.current.display().to_string();
        self.filter.clear();
        self.entries = Arc::default();
        self.visible.clear();
        self.revision += 1;
        self.selection.clear();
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

    /// Reads the current folder off the UI thread. The start page lists folders and drives.
    fn reload(&mut self, context: &ComponentContext<Self>) {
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
    fn load_drive_info(&self, context: &ComponentContext<Self>) {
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
    fn resort(&mut self) {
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
    fn apply_filter(&mut self) {
        let settings = self.store.get();
        let home = self.drives_shown();
        // Search results already match, and the walk decided about hidden items.
        let searching = self.search.is_some();
        let query = if searching {
            String::new()
        } else {
            self.filter.to_lowercase()
        };
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| home || searching || settings.show_hidden || !e.is_hidden)
            .filter(|(_, e)| home || searching || settings.show_system || !e.is_system)
            .filter(|(_, e)| {
                let name = e.name.to_lowercase();
                match settings.filter_match {
                    settings::FilterMatch::Anywhere => name.contains(&query),
                    settings::FilterMatch::Start => name.starts_with(&query),
                }
            })
            .map(|(index, _)| index)
            .collect();
        self.revision += 1;
        // Filtered out rows must not stay selected. While loading there are no rows yet.
        if !self.loading {
            let order: Vec<&Path> = self
                .visible
                .iter()
                .map(|&index| self.entries[index].path.as_path())
                .collect();
            self.selection.retain(&order);
        }
    }

    /// The entry selected last.
    fn lead_entry(&self) -> Option<&Entry> {
        let lead = self.selection.lead()?;
        self.entries.iter().find(|entry| entry.path == lead)
    }

    /// The selected folder, or else the shown one.
    /// The selected item, or else the shown folder.
    fn target_path(&self) -> PathBuf {
        match self.lead_entry() {
            Some(entry) if self.selection.len() == 1 => entry.path.clone(),
            _ => self.current.clone(),
        }
    }

    fn target_folder(&self) -> PathBuf {
        match self.lead_entry() {
            Some(entry) if self.selection.len() == 1 && entry.is_dir => entry.path.clone(),
            _ => self.current.clone(),
        }
    }

    /// The selected paths, top to bottom.
    fn selected(&self) -> Vec<PathBuf> {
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

    fn press(
        &mut self,
        path: PathBuf,
        pointer: PointerEventInfo,
        context: &ComponentContext<Self>,
    ) {
        let control = key_down(VK_CONTROL);
        let shift = key_down(VK_SHIFT);
        if pointer.is_right_button_pressed {
            return self.handle(Message::RowMenu(path, pointer), context);
        }
        if pointer.is_middle_button_pressed {
            let folder = self.entries.iter().any(|e| e.path == path && e.is_dir);
            if folder && self.store.get().middle_click {
                self.open_in_new_tab(path, context);
            }
            return;
        }
        if !pointer.is_left_button_pressed {
            return;
        }
        self.focus_later(context);
        // The check box adds and removes one row and never opens it.
        let on_check = self.store.get().item_checkboxes && pointer.x <= list::CHECK_EDGE;
        let control = control || on_check;
        let double = !control
            && !shift
            && self
                .last_press
                .take()
                .is_some_and(|(last, at)| last == path && at.elapsed() <= DOUBLE_CLICK);
        if double || (self.store.get().single_click && !control && !shift) {
            self.open(path, context);
            return;
        }
        let order: Vec<&Path> = self
            .visible
            .iter()
            .map(|&index| self.entries[index].path.as_path())
            .collect();
        // A selected row may start a drag of the whole selection.
        self.collapse = None;
        self.press_origin = (!on_check).then_some((pointer.window_x, pointer.window_y));
        if !shift && !control && self.selection.contains(&path) {
            self.collapse = Some(path.clone());
        } else if shift {
            self.selection.extend_to(&order, &path, control);
        } else if control {
            self.selection.toggle(&path);
        } else {
            self.selection.select(&path);
        }
        self.last_press = Some((path, Instant::now()));
    }

    /// Enters a folder or opens a file with the application the system chooses.
    fn open(&mut self, path: PathBuf, context: &ComponentContext<Self>) {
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

    fn open_menu(&mut self, items: Vec<Option<Command>>, pointer: PointerEventInfo) {
        self.command_palette = None;
        self.menu = Some(ContextMenu {
            x: pointer.window_x,
            y: pointer.window_y,
            items,
        });
    }

    /// A command of the sidebar menu, which acts on a folder of the sidebar.
    fn run_on(&mut self, command: Command, path: PathBuf, context: &ComponentContext<Self>) {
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

    fn toggle_pin(&mut self, folder: PathBuf) {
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

    /// Asks for the keyboard to move once the view has been rebuilt.
    fn focus_later(&mut self, context: &ComponentContext<Self>) {
        context.spawn_background(|_| {
            // A field that is about to appear cannot take the keyboard yet.
            std::thread::sleep(FOCUS_DELAY);
            Message::Focus
        });
    }

    /// Gives the keyboard to what is on top, or to the selected row.
    fn focus_now(&mut self) {
        let field = if self.command_palette.is_some() {
            Some(&self.palette_field)
        } else if self.batch.is_some() {
            Some(&self.batch_field)
        } else if self.path_editing {
            Some(&self.path_field)
        } else if self.naming.is_some() {
            Some(&self.name_field)
        } else if std::mem::take(&mut self.focus_search) {
            Some(&self.search_field)
        } else {
            None
        };
        // A reference that is not shown refuses, which needs no action.
        let _ = match field {
            Some(field) => field.request_focus(),
            None => self.row_focus.request_focus() || self.window_focus.request_focus(),
        };
    }

    fn confirm_name(&mut self, context: &ComponentContext<Self>) {
        let Some((naming, name)) = self.naming.clone() else {
            return;
        };
        let parent = self.current.clone();
        let job = match naming {
            Naming::Select => return self.select_matching(&name),
            Naming::Folder => Job::NewFolder { parent, name },
            Naming::File => Job::NewFile { parent, name },
            Naming::Rename(path) => {
                if path.file_name() == Some(name.as_ref()) {
                    self.naming = None;
                    return;
                }
                // Changing the extension asks for a second confirmation.
                let folder = self.entries.iter().any(|e| e.path == path && e.is_dir);
                if self.store.get().warn_extension_change
                    && !folder
                    && path.extension().is_some()
                    && path.extension() != Path::new(&name).extension()
                    && self.warned.as_ref() != Some(&name)
                {
                    self.error = Some(format!(
                        "The extension changes. Confirm again to rename to \"{name}\""
                    ));
                    self.warned = Some(name);
                    return;
                }
                Job::Rename { path, name }
            }
        };
        self.naming = None;
        self.warned = None;
        self.submit(job, context);
    }

    /// Selects the listed names that match the glob, ignoring case.
    fn select_matching(&mut self, pattern: &str) {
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
        self.selection.set(found);
        self.error = None;
        self.naming = None;
    }

    fn submit(&mut self, job: Job, context: &ComponentContext<Self>) {
        self.error = None;
        let label = job.label();
        let ops = features::elevated_ops(&job);
        let (id, control) = self.queue.submit(job);
        if let Some(ops) = ops {
            self.elevated.insert(id, ops);
        }
        self.jobs.push(ActiveJob { id, label, control });
        self.tick(context);
    }

    /// Redraws the progress while there are jobs.
    fn tick(&mut self, context: &ComponentContext<Self>) {
        if !self.ticking && !self.jobs.is_empty() {
            self.ticking = true;
            context.spawn_background(|_| {
                std::thread::sleep(PROGRESS_TICK);
                Message::Tick
            });
        }
    }

    fn queue_event(&mut self, event: Event, context: &ComponentContext<Self>) {
        match event {
            Event::Conflict { conflict, reply } => {
                let automatic = match self.store.get().conflict_choice {
                    ConflictChoice::Ask => None,
                    ConflictChoice::KeepBoth => Some(Decision::KeepBoth),
                    ConflictChoice::Skip => Some(Decision::Skip),
                };
                if let Some(decision) = automatic {
                    reply
                        .send(Some(Answer {
                            decision,
                            apply_to_all: true,
                        }))
                        .ok();
                } else {
                    self.conflict = Some((conflict.target.path.display().to_string(), reply));
                }
            }
            Event::Finished {
                id,
                report,
                can_undo,
                can_redo,
            } => {
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.finish(id, report, context);
            }
        }
    }

    fn finish(&mut self, id: JobId, report: Report, context: &ComponentContext<Self>) {
        self.jobs.retain(|job| job.id != id);
        let ops = self.elevated.remove(&id);
        let denied = features::access_denied(&report.errors);
        // Select what the job produced, if it is on screen.
        let here: Vec<_> = report
            .results
            .into_iter()
            .filter(|path| path.parent() == Some(self.current.as_path()))
            .collect();
        if !here.is_empty() {
            self.selection.set(here);
        }
        if let Some(first) = report.errors.first() {
            let more = match report.errors.len() - 1 {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            self.error = Some(format!("{first}{more}"));
        }
        if let Some(ops) = ops
            && denied
        {
            self.confirm = Some(Confirm::Panel(features::Panel {
                title: "Access denied".into(),
                body: "Retry this operation as administrator?".into(),
                styled: None,
                image: None,
                action: Some(("Retry as administrator", features::Action::Elevate(ops))),
            }));
        }
        self.reload(context);
    }

    fn answer(&mut self, decision: Option<Decision>) {
        if let Some((_, reply)) = self.conflict.take() {
            reply
                .send(decision.map(|decision| Answer {
                    decision,
                    apply_to_all: false,
                }))
                .ok();
        }
    }
}

fn open_error(path: &Path) -> Option<String> {
    open::that_detached(path)
        .err()
        .map(|error| format!("Cannot open {}: {error}", path.display()))
}

fn open_outside(path: PathBuf, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| Message::Opened(open_error(&path)));
}
