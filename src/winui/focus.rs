//! The keyboard: reading keys and moving the focus.

use std::sync::Arc;

use windows_reactor::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;

use super::{FOCUS_DELAY, FileManager, Message, keys};

/// Waits for the next key off the UI thread and tells whether it was typed.
pub(super) fn next_key(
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

pub(super) fn key_down(key: u16) -> bool {
    // SAFETY: reads the keyboard state of the calling thread; any key code is valid.
    unsafe { GetKeyState(key.into()) < 0 }
}

impl FileManager {
    /// Asks for the keyboard to move once the view has been rebuilt.
    pub(super) fn focus_later(&mut self, context: &ComponentContext<Self>) {
        context.spawn_background(|_| {
            // A field that is about to appear cannot take the keyboard yet.
            std::thread::sleep(FOCUS_DELAY);
            Message::Focus
        });
    }

    /// Gives the keyboard to what is on top, or to the selected row.
    pub(super) fn focus_now(&mut self) {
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
}
