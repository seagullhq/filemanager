//! The keyboard. WinUI offers the window only a few accelerators, so a hook on the
//! window thread reports the keys. Whether a text field has the keyboard is asked
//! from UI Automation on another thread, before a key is acted on.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, UIA_EditControlTypeId};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F2, VK_F5,
    VK_HOME, VK_LEFT, VK_MENU, VK_OEM_COMMA, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{CallNextHookEx, SetWindowsHookExW, WH_KEYBOARD};

use super::commands::{Command, PALETTE};

#[derive(Clone, Copy, Debug, Default)]
pub struct Key {
    pub code: u16,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    /// A text field has the keyboard.
    pub typing: bool,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Run(Command),
    /// Enter in a text field.
    Submit,
    /// Escape.
    Cancel,
    /// Backspace in the file list.
    Erase,
    Move {
        step: isize,
        extend: bool,
    },
    /// Tab in the address bar.
    Complete,
}

/// More rows than a folder can hold, so that a step reaches an end.
pub const TO_END: isize = isize::MAX / 2;

/// A key with its modifiers, as a shortcut names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub code: u16,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Reads a shortcut such as `Ctrl+Shift+K`, `Alt+Left` or `F5`. Names are not
/// case sensitive. `None` for anything it does not know.
pub fn parse_chord(text: &str) -> Option<Chord> {
    let mut chord = Chord {
        code: 0,
        control: false,
        shift: false,
        alt: false,
    };
    let mut code = None;
    for part in text.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => chord.control = true,
            "shift" => chord.shift = true,
            "alt" => chord.alt = true,
            _ => {
                if code.replace(key_code(part)?).is_some() {
                    return None;
                }
            }
        }
    }
    chord.code = code?;
    Some(chord)
}

fn key_code(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    let code = match lower.as_str() {
        "enter" | "return" => VK_RETURN,
        "delete" | "del" => VK_DELETE,
        "backspace" => VK_BACK,
        "tab" => VK_TAB,
        "escape" | "esc" => VK_ESCAPE,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "home" => VK_HOME,
        "end" => VK_END,
        "comma" | "," => VK_OEM_COMMA,
        _ => {
            if let Some(number) = lower.strip_prefix('f').and_then(|n| n.parse::<u16>().ok())
                && (1..=12).contains(&number)
            {
                return Some(VK_F1 + number - 1);
            }
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                // Letters and digits; their codes are the upper-case ASCII codes.
                (Some(c), None) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u16,
                _ => return None,
            }
        }
    };
    Some(code)
}

/// The command with this name, as `Command` writes its variants (`"Copy"`).
pub fn command_named(name: &str) -> Option<Command> {
    PALETTE
        .into_iter()
        .chain([Command::Palette, Command::OpenInNewTab])
        .find(|command| format!("{command:?}") == name)
}

impl Key {
    pub fn is_enter(self) -> bool {
        self.code == VK_RETURN
    }

    pub fn is_permanent_delete(self) -> bool {
        self.code == VK_DELETE && self.shift && !self.typing
    }

    fn chord(self) -> Chord {
        Chord {
            code: self.code,
            control: self.control,
            shift: self.shift,
            alt: self.alt,
        }
    }

    /// What the key stands for, with the default shortcuts only. Tests use it.
    #[cfg(test)]
    pub fn action(self, palette: bool, settings: bool) -> Option<Action> {
        self.action_with(palette, settings, &BTreeMap::new())
    }

    /// What the key stands for. A custom shortcut (command name to keys) comes
    /// first, outside text fields and the palette; the defaults follow.
    pub fn action_with(
        self,
        palette: bool,
        settings: bool,
        custom: &BTreeMap<String, String>,
    ) -> Option<Action> {
        if !palette && !self.typing {
            let custom_command = custom.iter().find_map(|(name, keys)| {
                (parse_chord(keys)? == self.chord())
                    .then(|| command_named(name))
                    .flatten()
            });
            if let Some(command) = custom_command {
                return Some(Action::Run(command));
            }
        }
        self.default_action(palette, settings)
    }

    /// The default shortcuts.
    fn default_action(self, palette: bool, settings: bool) -> Option<Action> {
        use Command as C;
        let Key {
            code,
            control,
            shift,
            alt,
            typing,
        } = self;
        let letter = u8::try_from(code).ok().map(char::from).unwrap_or('\0');
        if code == VK_ESCAPE {
            return Some(Action::Cancel);
        }
        if palette {
            return match code {
                VK_RETURN => Some(Action::Submit),
                VK_UP => Some(Action::Move {
                    step: -1,
                    extend: false,
                }),
                VK_DOWN => Some(Action::Move {
                    step: 1,
                    extend: false,
                }),
                _ if control && shift && letter == 'P' => Some(Action::Run(C::Palette)),
                _ => None,
            };
        }
        // Shortcuts that work everywhere, in text fields too.
        let window = match (control, shift, alt, code) {
            (false, false, true, VK_LEFT) => Some(C::Back),
            (false, false, true, VK_RIGHT) => Some(C::Forward),
            (false, false, true, VK_UP) => Some(C::Up),
            (false, false, false, VK_F5) => Some(C::Refresh),
            (true, false, false, VK_TAB) => Some(C::NextTab),
            (true, true, false, VK_TAB) => Some(C::PreviousTab),
            (true, false, false, VK_OEM_COMMA) => Some(C::Settings),
            (true, false, false, _) => match letter {
                'L' => Some(C::EditAddress),
                'F' => Some(C::Filter),
                'T' => Some(C::NewTab),
                'W' => Some(C::CloseTab),
                'I' => Some(C::ToggleDetails),
                'D' => Some(C::Pin),
                'P' => Some(C::PlayPause),
                _ => None,
            },
            (true, true, false, _) => match letter {
                'N' => Some(C::NewFolder),
                'F' => Some(C::SearchSubfolders),
                'P' => Some(C::Palette),
                'T' => Some(C::ReopenTab),
                'S' => Some(C::FolderSizes),
                _ => None,
            },
            (true, false, true, _) => match letter {
                'N' => Some(C::NewFile),
                'T' => Some(C::Terminal),
                _ => None,
            },
            _ => None,
        };
        if let Some(command) = window {
            return Some(Action::Run(command));
        }
        if typing {
            return match (control, code) {
                (true, VK_RETURN) => Some(Action::Run(C::SearchSubfolders)),
                (false, VK_RETURN) => Some(Action::Submit),
                (false, VK_TAB) => Some(Action::Complete),
                _ => None,
            };
        }
        // The rest acts on the file list, which the settings page hides.
        if settings {
            return None;
        }
        let step = match code {
            VK_UP => Some(-1),
            VK_DOWN => Some(1),
            VK_HOME => Some(-TO_END),
            VK_END => Some(TO_END),
            _ => None,
        };
        if let Some(step) = step
            && !control
            && !alt
        {
            return Some(Action::Move {
                step,
                extend: shift,
            });
        }
        let command = match (control, shift, alt, code) {
            (false, false, false, VK_RETURN) => C::Open,
            (false, false, true, VK_RETURN) => C::Properties,
            (false, false, false, VK_BACK) => return Some(Action::Erase),
            (false, false, false, VK_F2) => C::Rename,
            (false, false, false, VK_DELETE) => C::Trash,
            (false, true, false, VK_DELETE) => C::Delete,
            (true, false, false, _) => match letter {
                'C' => C::Copy,
                'X' => C::Cut,
                'V' => C::Paste,
                'A' => C::SelectAll,
                'Z' => C::Undo,
                'Y' => C::Redo,
                'H' => C::ToggleHidden,
                _ => return None,
            },
            (true, true, false, _) => match letter {
                'C' => C::CopyPath,
                'D' => C::Duplicate,
                'A' => C::SelectPattern,
                'I' => C::InvertSelection,
                'Z' => C::Redo,
                _ => return None,
            },
            _ => return None,
        };
        Some(Action::Run(command))
    }
}

thread_local! {
    static PRESSED: RefCell<Option<Sender<Key>>> = const { RefCell::new(None) };
}

fn down(key: u16) -> bool {
    // SAFETY: reads the keyboard state of the calling thread; any key code is valid.
    unsafe { GetKeyState(key.into()) < 0 }
}

unsafe extern "system" fn hook(code: i32, key: WPARAM, info: LPARAM) -> LRESULT {
    // Bit 31 marks a release and bit 30 a repeat.
    let released = info & (1 << 31) != 0;
    let repeated = info & (1 << 30) != 0;
    let code_of = key as u16;
    // Code 0 is a message that is being taken from the queue.
    if code == 0 && !released && !(repeated && code_of == VK_DELETE) {
        let key = Key {
            code: code_of,
            control: down(VK_CONTROL),
            shift: down(VK_SHIFT),
            alt: down(VK_MENU),
            typing: false,
        };
        PRESSED.with_borrow(|sender| {
            if let Some(sender) = sender {
                sender.send(key).ok();
            }
        });
    }
    // SAFETY: passes the arguments on as they came.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, code_of as WPARAM, info) }
}

/// Starts reporting the keys of the calling thread, which must be the window's.
pub fn listen() -> Receiver<Key> {
    let (sender, keys) = channel();
    PRESSED.set(Some(sender));
    // SAFETY: the hook is a function of this program and watches this thread only;
    // Windows removes it when the thread ends.
    unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD,
            Some(hook),
            std::ptr::null_mut(),
            GetCurrentThreadId(),
        );
    }
    keys
}

/// Whether a text field has the keyboard. Call away from the window thread. When
/// it cannot be told, the answer is yes, so that no key removes files by mistake.
pub fn typing() -> bool {
    // SAFETY: creates and uses a COM object on this thread, which is initialised
    // first; a thread that already is initialised reports so and works as well.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let automation: windows::core::Result<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER);
        automation
            .and_then(|automation| automation.GetFocusedElement())
            .and_then(|element| element.CurrentControlType())
            .map_or(true, |kind| kind == UIA_EditControlTypeId)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u16, control: bool, shift: bool, typing: bool) -> Key {
        Key {
            code,
            control,
            shift,
            typing,
            alt: false,
        }
    }

    #[test]
    fn text_fields_keep_their_keys() {
        let delete = key(VK_DELETE, false, false, true);
        assert_eq!(delete.action(false, false), None);
        assert!(!key(VK_DELETE, false, true, true).is_permanent_delete());
        assert_eq!(
            key(b'V'.into(), true, false, true).action(false, false),
            None
        );
        assert_eq!(
            key(VK_RETURN, false, false, true).action(false, false),
            Some(Action::Submit)
        );
    }

    #[test]
    fn shortcut_text_is_read() {
        assert_eq!(
            parse_chord("ctrl+SHIFT+k"),
            Some(Chord {
                code: b'K'.into(),
                control: true,
                shift: true,
                alt: false,
            })
        );
        assert_eq!(parse_chord("Alt+Left").map(|c| c.code), Some(VK_LEFT));
        assert_eq!(parse_chord("F5").map(|c| c.code), Some(VK_F5));
        assert_eq!(parse_chord("F12").map(|c| c.code), Some(VK_F1 + 11));
        assert_eq!(parse_chord("Ctrl+,").map(|c| c.code), Some(VK_OEM_COMMA));
        assert_eq!(parse_chord("Ctrl+"), None);
        assert_eq!(parse_chord("Ctrl+Foo"), None);
        assert_eq!(parse_chord("A+B"), None);
        assert_eq!(parse_chord("Ctrl"), None);
    }

    #[test]
    fn custom_shortcuts_add_to_the_defaults() {
        let custom = BTreeMap::from([("Copy".to_string(), "Ctrl+Shift+K".to_string())]);
        let press = key(b'K'.into(), true, true, false);
        assert_eq!(
            press.action_with(false, false, &custom),
            Some(Action::Run(Command::Copy))
        );
        // Without the setting the key does nothing, and the default keys still work.
        assert_eq!(press.action(false, false), None);
        assert_eq!(
            key(b'C'.into(), true, false, false).action_with(false, false, &custom),
            Some(Action::Run(Command::Copy))
        );
        // A text field keeps its keys, so the custom one does not apply there.
        let typing = Key {
            typing: true,
            ..press
        };
        assert_eq!(typing.action_with(false, false, &custom), None);
        let unknown = BTreeMap::from([("Nothing".to_string(), "Ctrl+Shift+K".to_string())]);
        assert_eq!(press.action_with(false, false, &unknown), None);
    }

    #[test]
    fn list_keys_run_commands() {
        let run = |k: Key| k.action(false, false);
        assert_eq!(
            run(key(VK_DELETE, false, false, false)),
            Some(Action::Run(Command::Trash))
        );
        assert_eq!(
            run(key(VK_DELETE, false, true, false)),
            Some(Action::Run(Command::Delete))
        );
        assert_eq!(
            run(key(b'P'.into(), true, true, false)),
            Some(Action::Run(Command::Palette))
        );
        // The settings page has no list to delete from.
        assert_eq!(
            key(VK_DELETE, false, false, false).action(false, true),
            None
        );
    }
}
