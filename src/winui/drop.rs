//! Drag and drop of files. A drag inside the window is followed here, because the
//! window gets no drop events for a system drag that it started itself. Once the
//! pointer leaves the window, the system drag takes over, for other applications.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use windows_reactor::*;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetAsyncKeyState, GetKeyState, VK_LBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, GetWindowRect, KillTimer, SM_SWAPBUTTON, SetTimer,
};

use super::view::Context;
use super::{FileManager, Message};
use crate::drag_out;
use crate::fs::is_home_page;
use crate::ops::Job;

/// How far a pressed pointer moves before it drags.
const DRAG_DISTANCE: f64 = 6.0;

/// How often a drag looks at the pointer.
const DRAG_TICK: std::time::Duration = std::time::Duration::from_millis(30);

/// Where a followed drag is.
pub enum Pointer {
    Held,
    Released,
    /// Held outside the window, which is the given handle.
    Left,
}

/// Reads the pointer from any thread.
fn pointer(window: isize) -> Pointer {
    // SAFETY: both calls only read the input state of the system.
    let button = unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        if swapped { VK_RBUTTON } else { VK_LBUTTON }
    };
    // SAFETY: as above.
    if unsafe { GetAsyncKeyState(button.into()) } >= 0 {
        return Pointer::Released;
    }
    let mut at = POINT { x: 0, y: 0 };
    let mut area = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: both write to the plain structures given; a bad handle fails.
    let known =
        unsafe { GetCursorPos(&mut at) != 0 && GetWindowRect(window as HWND, &mut area) != 0 };
    let inside = at.x >= area.left && at.x < area.right && at.y >= area.top && at.y < area.bottom;
    if known && !inside {
        Pointer::Left
    } else {
        Pointer::Held
    }
}

/// The files to drag, and where the outcome goes.
type Waiting = (Vec<PathBuf>, std::sync::mpsc::Sender<Option<String>>);

thread_local! {
    /// The drag that waits for the timer, and where its outcome goes.
    static WAITING: RefCell<Option<Waiting>> =
        const { RefCell::new(None) };
}

/// Compares drive letters or shares without touching the disk.
fn same_drive(a: &Path, b: &Path) -> bool {
    let root = |path: &Path| {
        path.components()
            .next()
            .map(|part| part.as_os_str().to_ascii_lowercase())
    };
    root(a) == root(b)
}

/// The job that a drop stands for, if any. `forced` asks to copy (`true`) or to
/// move. Otherwise files from this window move within a drive and are copied
/// between drives, and files from other applications are always copied.
pub fn drop_job(
    sources: &[PathBuf],
    into: &Path,
    forced: Option<bool>,
    external: bool,
) -> Option<Job> {
    // Dropping a selection onto one of its own items is a slip of the hand.
    if sources.is_empty() || is_home_page(into) || sources.iter().any(|source| source == into) {
        return None;
    }
    let copy = forced
        .unwrap_or_else(|| external || sources.iter().any(|source| !same_drive(source, into)));
    let into = into.to_path_buf();
    if copy {
        let sources = sources.to_vec();
        return Some(Job::Copy { sources, into });
    }
    // Moving an item to where it already is does nothing.
    let sources: Vec<_> = sources
        .iter()
        .filter(|source| source.parent() != Some(into.as_path()))
        .cloned()
        .collect();
    (!sources.is_empty()).then_some(Job::Move { sources, into })
}

/// Makes drop targets, also for rows that are built later.
#[derive(Clone)]
pub struct Targets(std::rc::Rc<dyn Fn(Message)>);

impl Targets {
    pub fn new(context: &Context) -> Self {
        let sender = context.sender();
        Self(std::rc::Rc::new(move |message| {
            sender.send(message);
        }))
    }

    /// A surface that takes files for `folder`.
    pub fn surface(&self, folder: PathBuf) -> Border {
        let send = self.0.clone();
        let (enter, leave) = (self.0.clone(), self.0.clone());
        let (entered, left) = (folder.clone(), folder.clone());
        let policy = DragDropPolicy::new().storage_items(
            DragDropAction::new(DragDropOperation::Copy).caption("Drop into this folder"),
        );
        Border::new()
            .drop_policy(policy)
            .on_pointer_entered(move |pointer: PointerEventInfo| {
                if pointer.is_left_button_pressed {
                    enter(Message::Over(entered.clone(), true));
                }
            })
            .on_pointer_exited(move |_: PointerEventInfo| {
                leave(Message::Over(left.clone(), false));
            })
            .on_drop(move |data: DroppedData| {
                if let DroppedData::StorageItems(items) = data {
                    let paths = items.into_iter().map(|item| item.path.into()).collect();
                    send(Message::Dropped(paths, folder.clone()));
                }
            })
    }
}

/// Runs the system drag from the message loop. It runs a loop of its own until the
/// drop, which reports events to the window, so the window must be free.
unsafe extern "system" fn start_drag(window: HWND, _: u32, timer: usize, _: u32) {
    // SAFETY: ends the timer that called.
    unsafe { KillTimer(window, timer) };
    let Some((paths, done)) = WAITING.take() else {
        return;
    };
    // SAFETY: both only read the state of this thread.
    let (held, active) = unsafe {
        (
            GetKeyState(VK_LBUTTON.into()) < 0,
            GetActiveWindow() as isize,
        )
    };
    let result = if held {
        drag_out::drag(drag_out::Handle(active), &paths)
    } else {
        Ok(())
    };
    done.send(result.err().map(|error| format!("{error:#}")))
        .ok();
}

impl FileManager {
    /// A surface where dropped files go into `folder`.
    pub(super) fn droppable(&self, context: &Context, folder: PathBuf) -> Border {
        Targets::new(context).surface(folder)
    }

    pub(super) fn dropped(
        &mut self,
        sources: Vec<PathBuf>,
        into: PathBuf,
        context: &ComponentContext<Self>,
    ) {
        // Files dragged out and back again are still files of this window.
        let own =
            !self.dragging.is_empty() && sources.iter().all(|path| self.dragging.contains(path));
        // Control asks to copy and Shift to move.
        let forced = if super::key_down(super::VK_CONTROL) {
            Some(true)
        } else {
            super::key_down(super::VK_SHIFT).then_some(false)
        };
        if let Some(job) = drop_job(&sources, &into, forced, !own) {
            self.submit(job, context);
        }
    }

    /// Starts to drag once a pressed pointer has moved away.
    pub(super) fn drag_moved(
        &mut self,
        pointer: PointerEventInfo,
        context: &ComponentContext<Self>,
    ) {
        let Some((x, y)) = self.press_origin else {
            return;
        };
        if !pointer.is_left_button_pressed {
            self.press_origin = None;
            return;
        }
        if (pointer.window_x - x).hypot(pointer.window_y - y) < DRAG_DISTANCE {
            return;
        }
        self.press_origin = None;
        self.collapse = None;
        self.last_press = None;
        let paths = self.selected();
        if paths.is_empty() || !self.dragging.is_empty() {
            return;
        }
        self.dragging = paths;
        self.over.clear();
        // SAFETY: reads the window of this thread.
        let window = unsafe { GetActiveWindow() } as isize;
        follow(window, context);
    }

    /// The folder a drop would go into: the innermost one under the pointer.
    pub(super) fn drop_folder(&self) -> Option<&PathBuf> {
        self.over
            .iter()
            .max_by_key(|path| path.components().count())
    }

    pub(super) fn drag_tick(
        &mut self,
        window: isize,
        pointer: Pointer,
        context: &ComponentContext<Self>,
    ) {
        if self.dragging.is_empty() {
            return;
        }
        match pointer {
            Pointer::Held => follow(window, context),
            Pointer::Released => {
                if let Some(folder) = self.drop_folder().cloned() {
                    let sources = self.dragging.clone();
                    self.dropped(sources, folder, context);
                }
                self.dragging.clear();
                self.over.clear();
            }
            Pointer::Left => {
                let (done, outcome) = std::sync::mpsc::channel();
                WAITING.set(Some((self.dragging.clone(), done)));
                self.over.clear();
                // SAFETY: a timer of this thread without a window, ended by its
                // callback.
                unsafe { SetTimer(std::ptr::null_mut(), 0, 0, Some(start_drag)) };
                context.spawn_background(move |_| Message::Dragged(outcome.recv().ok().flatten()));
            }
        }
    }
}

/// Looks at the pointer again after a moment.
fn follow(window: isize, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| {
        std::thread::sleep(DRAG_TICK);
        Message::Drag(window, pointer(window))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_choose_between_copy_and_move() {
        let root = std::env::temp_dir();
        let (file, folder) = (root.join("a.txt"), root.join("folder"));
        let sources = [file.clone()];
        let moves = |job| matches!(job, Some(Job::Move { .. }));
        let copies = |job| matches!(job, Some(Job::Copy { .. }));

        assert!(moves(drop_job(&sources, &folder, None, false)));
        assert!(copies(drop_job(&sources, &folder, Some(true), false)));
        assert!(copies(drop_job(&sources, &folder, None, true)));
        assert!(moves(drop_job(&sources, &folder, Some(false), true)));
        assert!(drop_job(&sources, &root, None, false).is_none());
        assert!(drop_job(&sources, &file, Some(true), false).is_none());
        assert!(drop_job(&[], &folder, None, true).is_none());
        assert!(drop_job(&sources, Path::new(""), Some(true), false).is_none());
        let other = Path::new(r"\\server\share");
        assert!(copies(drop_job(&sources, other, None, false)));
        assert!(same_drive(Path::new(r"c:\a"), Path::new(r"C:\b")));
    }
}
