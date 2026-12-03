//! The WinUI 3 window: state and messages. `view` builds what is shown.

mod commands;
mod details_view;
mod drop;
mod features;
mod focus;
mod grid_view;
mod home;
mod icons;
mod index_state;
mod init;
mod jobs;
mod keys;
mod list;
mod listing;
mod miller_view;
mod navigation;
mod overlays;
mod panels;
mod pointer;
mod settings_view;
mod sidebar;
mod tabs;
mod theme;
mod tools;
mod ui;
mod update;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use windows_reactor::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_SHIFT};

use self::commands::Command;
use self::focus::key_down;
use self::overlays::{ContextMenu, Palette};
use self::panels::{Batches, Pane, Search};
use self::tabs::Tab;
use self::tools::{AudioAction, Batch, BatchField, Changes, Counted, Sizes};
use crate::audio::Audio;
use crate::clipboard::FileClipboard;
use crate::details::Details;
use crate::fs::{DriveInfo, Entry, SortKey};
use crate::library::Library;
use crate::ops::{Answer, Control, Decision, Event, JobId, Queue};
use crate::remote::browse::Browser;
use crate::selection::Selection;
use crate::settings::{Settings, Store};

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
    visible: Arc<Vec<usize>>,
    /// Changes whenever the rows change, for the virtualized list.
    revision: u64,
    /// Results of older directory loads are ignored.
    generation: u64,
    selection: Arc<Selection>,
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
    thumbs: HashMap<PathBuf, EncodedImage>,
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

impl Component for FileManager {
    /// The folder given on the command line.
    type Input = Option<PathBuf>;
    type Message = Message;

    fn create(input: &Self::Input, context: &ComponentContext<Self>) -> Self {
        Self::init(input, context)
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        self.handle(message, context);
        self.sync_details(context);
    }

    fn view(&self, _input: &Self::Input, context: &mut ViewContext<Self>) -> View {
        self.render(context)
    }
}
