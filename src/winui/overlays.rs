//! What floats over the window: the context menu and the command palette.

use windows_reactor::*;

use super::commands::{Command, PALETTE, Target};
use super::theme::{CONTROL_HEIGHT_MD, RADIUS_LG, SPACE_SM, SPACE_XS, brush};
use super::ui::{caption, empty_state, input, list_button, rule, selected, surface};
use super::view::Context;
use super::{FileManager, Message, icons};

const MENU_WIDTH: f64 = 280.0;
const ITEM_HEIGHT: f64 = CONTROL_HEIGHT_MD;
/// A line of one pixel with room above and below it.
const SEPARATOR_HEIGHT: f64 = 1.0 + 2.0 * SPACE_XS;
/// What a panel adds around its content: the padding and the line.
const PANEL_FRAME: f64 = 2.0 * (SPACE_XS + 1.0);
const PALETTE_WIDTH: f64 = 520.0;
/// The matches shown at once.
const SHOWN: usize = 10;

/// Where the context menu is and what it offers; `None` draws a line.
pub struct ContextMenu {
    pub x: f64,
    pub y: f64,
    pub items: Vec<Option<Command>>,
}

#[derive(Default)]
pub struct Palette {
    pub text: String,
    pub chosen: usize,
}

/// The commands whose name holds every word of `text`.
pub fn matches(text: &str) -> Vec<Command> {
    let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
    PALETTE
        .into_iter()
        .filter(|command| {
            let label = command.label().to_lowercase();
            words.iter().all(|word| label.contains(word))
        })
        .collect()
}

/// Menus of the list, of empty space and of the sidebar. With `adaptive`, only
/// the commands that apply to the selection are listed.
pub fn row_menu(targets: &[Target], adaptive: bool) -> Vec<Option<Command>> {
    use Command::*;
    let keep = |list: &[Command]| -> Vec<Command> {
        list.iter()
            .copied()
            .filter(|command| !adaptive || command.applies(targets))
            .collect()
    };
    let sections: Vec<Vec<Command>> = [
        keep(&[Open, OpenInNewTab, Terminal, Pin]),
        keep(&[Cut, Copy, Paste, Duplicate, CopyPath]),
        keep(&[Properties, Rename, Compress, Extract, Trash, Delete]),
    ]
    .into_iter()
    .filter(|section| !section.is_empty())
    .collect();
    let slices: Vec<&[Command]> = sections.iter().map(Vec::as_slice).collect();
    slices.join_sections()
}

pub fn folder_menu() -> Vec<Option<Command>> {
    use Command::*;
    [
        &[NewFolder, NewFile, Paste][..],
        &[SelectAll, SelectPattern, InvertSelection],
        &[Terminal, FolderSizes, Undo, Redo, Refresh],
    ]
    .join_sections()
}

trait Sections {
    /// The commands with a line between the groups.
    fn join_sections(&self) -> Vec<Option<Command>>;
}

impl Sections for [&[Command]] {
    fn join_sections(&self) -> Vec<Option<Command>> {
        let mut items = Vec::new();
        for (index, section) in self.iter().enumerate() {
            if index > 0 {
                items.push(None);
            }
            items.extend(section.iter().copied().map(Some));
        }
        items
    }
}

impl FileManager {
    pub(super) fn palette_open(&self) -> bool {
        self.command_palette.is_some()
    }

    pub(super) fn toggle_palette(&mut self, context: &ComponentContext<Self>) {
        self.menu = None;
        self.command_palette = match self.command_palette {
            Some(_) => None,
            None => Some(Palette::default()),
        };
        self.focus_later(context);
    }

    /// Runs `command`, or the chosen one of the palette.
    pub(super) fn run_palette(
        &mut self,
        command: Option<Command>,
        context: &ComponentContext<Self>,
    ) {
        let Some(palette) = self.command_palette.take() else {
            return;
        };
        if let Some(command) =
            command.or_else(|| matches(&palette.text).get(palette.chosen).copied())
        {
            self.run(command, context);
        }
    }

    /// An empty view, the context menu or the palette, over the whole window.
    pub(super) fn overlays(&self, context: &Context) -> View {
        if let Some(menu) = &self.menu {
            return self.context_menu(context, menu);
        }
        match &self.command_palette {
            Some(palette) => self.command_palette_view(context, palette),
            None => View::empty(),
        }
    }

    /// A surface that covers the window; a press on it closes what it holds.
    fn backdrop(&self, context: &Context, shade: u8, content: View) -> View {
        let sender = context.sender();
        Border::new()
            .grid_row(0)
            .background(brush(Color::argb(shade, 0, 0, 0)))
            .on_pointer_pressed(move |_: PointerEventInfo| {
                sender.send(Message::CloseOverlay);
            })
            .content(content)
    }

    /// The panel of a menu or of the palette.
    fn panel(&self, width: f64) -> Border {
        let palette = self.palette();
        surface(RADIUS_LG, brush(palette.card), brush(palette.subtle_border))
            .width(width)
            .padding(Thickness::uniform(SPACE_XS))
    }

    fn item(&self, context: &Context, command: Command, chosen: bool, palette_item: bool) -> View {
        let palette = self.palette();
        let width = if palette_item {
            PALETTE_WIDTH
        } else {
            MENU_WIDTH
        } - 36.0;
        let button = list_button(&palette, ITEM_HEIGHT)
            .on_click(context.callback(move |()| {
                if palette_item {
                    Message::PaletteRun(command)
                } else {
                    Message::MenuRun(command)
                }
            }))
            .content(
                Grid::new()
                    .width(width)
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        TextBlock::new()
                            .margin(Thickness::xy(0.0, -2.0))
                            .text(command.label()),
                        caption(palette.text_tertiary)
                            .grid_column(1)
                            .margin(Thickness::xy(0.0, -2.0))
                            .vertical_alignment(VerticalAlignment::Center)
                            .text(command.keys()),
                    )),
            );
        selected(chosen, palette.accent_soft, palette.accent, 16.0, button)
    }

    fn context_menu(&self, context: &Context, menu: &ContextMenu) -> View {
        let line = self.palette().subtle_border;
        let height: f64 = menu
            .items
            .iter()
            .map(|item| {
                if item.is_some() {
                    ITEM_HEIGHT
                } else {
                    SEPARATOR_HEIGHT
                }
            })
            .sum::<f64>()
            + PANEL_FRAME;
        // Kept inside the window.
        let height = height.min(self.height - 8.0);
        let x = menu.x.min(self.width - MENU_WIDTH - 4.0).max(0.0);
        let y = menu.y.min(self.height - height - 4.0).max(0.0);
        let items = menu.items.iter().enumerate().map(|(index, item)| {
            let view: View = match item {
                Some(command) => self.item(context, *command, false, false),
                None => rule(line)
                    .height(1.0)
                    .margin(Thickness::xy(SPACE_SM, SPACE_XS))
                    .into(),
            };
            KeyedView::new(index, view)
        });
        let panel = self
            .panel(MENU_WIDTH)
            .height(height)
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Top)
            .margin(Thickness::new(x, y, 0.0, 0.0))
            .content(ScrollViewer::new().content(StackPanel::new().keyed_children(items)));
        self.backdrop(context, 1, panel)
    }

    fn command_palette_view(&self, context: &Context, state: &Palette) -> View {
        let found = matches(&state.text);
        // The shown part follows the chosen command.
        let first = state.chosen.saturating_sub(SHOWN - 1);
        let items = found
            .iter()
            .enumerate()
            .skip(first)
            .take(SHOWN)
            .map(|(index, &command)| {
                let item = self.item(context, command, index == state.chosen, true);
                KeyedView::new(command.label(), item)
            });
        let results: View = if found.is_empty() {
            empty_state(
                &self.palette(),
                icons::SEARCH_X,
                "No matching commands",
                "Try fewer or different words.",
            )
        } else {
            StackPanel::new().keyed_children(items)
        };
        let panel = self
            .panel(PALETTE_WIDTH)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Top)
            .margin(Thickness::new(0.0, 80.0, 0.0, 0.0))
            .content(
                StackPanel::new().spacing(SPACE_XS).children((
                    input(context, &state.text, "Type a command", Message::PaletteText)
                        .element_ref(&self.palette_field),
                    results,
                )),
            );
        self.backdrop(context, 0x66, panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_finds_commands_by_words() {
        assert_eq!(matches("tab reopen"), [Command::ReopenTab]);
        assert_eq!(matches("").len(), PALETTE.len());
        assert!(matches("no such command").is_empty());
    }
}
