//! The command bar of a folder.

use windows_reactor::*;

use super::Context;
use crate::fs::SortKey;
use crate::settings::ViewMode;
use crate::winui::commands::Command;
use crate::winui::theme::{CONTROL_HEIGHT_MD, Palette, SPACE_XS};
use crate::winui::ui::{beside, chosen, divider, ghost, icon_button, label, row, strip, tool};
use crate::winui::{FileManager, Message, icons};

const SORTS: [(SortKey, &str); 5] = [
    (SortKey::Name, "Name"),
    (SortKey::Modified, "Date modified"),
    (SortKey::Created, "Date created"),
    (SortKey::Size, "Size"),
    (SortKey::Type, "Type"),
];

impl FileManager {
    pub(super) fn commands(&self, context: &Context, palette: &Palette) -> View {
        let settings = self.store.get();
        let count = self.selection.len();
        let some = count > 0;
        let show_details = !settings.show_details;
        let show_hidden = !settings.show_hidden;
        let drop_down = |icon, text: &str| {
            row(
                6.0,
                (
                    icons::show(icon, palette.foreground, 16.0),
                    label(text),
                    icons::show(icons::CHEVRON_DOWN, palette.foreground, 12.0),
                ),
            )
        };

        let sender = context.sender();
        let new = ghost(palette)
            .height(CONTROL_HEIGHT_MD)
            .content(drop_down(icons::PLUS, "New"))
            .menu(Menu::new(
                [
                    MenuItem::item("folder", "Folder"),
                    MenuItem::item("file", "File"),
                ],
                move |label: String| {
                    sender.send(match label.as_str() {
                        "Folder" => Message::NewFolder,
                        _ => Message::NewFile,
                    });
                },
            ));

        let mark =
            |chosen: bool, text: &str| format!("{}{text}", if chosen { "✓  " } else { "     " });
        let mut sorts: Vec<MenuItem> = SORTS
            .iter()
            .map(|&(key, name)| MenuItem::item(name, mark(key == settings.sort_key, name)))
            .collect();
        sorts.push(MenuItem::separator("direction"));
        for (up, name) in [(true, "Ascending"), (false, "Descending")] {
            sorts.push(MenuItem::item(name, mark(up == settings.ascending, name)));
        }
        let sender = context.sender();
        let sort = ghost(palette)
            .height(CONTROL_HEIGHT_MD)
            .content(drop_down(icons::ARROW_UP_DOWN, "Sort"))
            .menu(Menu::new(sorts, move |clicked: String| {
                let key = SORTS.iter().find(|(_, name)| clicked.ends_with(name));
                if let Some(&(key, _)) = key {
                    sender.send(Message::Change(Box::new(move |s| s.sort_key = key)));
                } else {
                    let up = clicked.ends_with("Ascending");
                    sender.send(Message::Change(Box::new(move |s| s.ascending = up)));
                }
            }));

        let sender = context.sender();
        let view = ghost(palette)
            .height(CONTROL_HEIGHT_MD)
            .content(drop_down(icons::PANEL_RIGHT, "View"))
            .menu(Menu::new(
                [
                    MenuItem::item("Details", "Details"),
                    MenuItem::item("List", "List"),
                    MenuItem::item("Grid", "Grid"),
                    MenuItem::item("Miller", "Miller columns"),
                    MenuItem::separator("scope"),
                    MenuItem::item("Reset", "Reset folder"),
                ],
                move |clicked: String| {
                    let mode = match clicked.as_str() {
                        "List" => Some(ViewMode::List),
                        "Grid" => Some(ViewMode::Grid),
                        "Miller" => Some(ViewMode::Miller),
                        "Details" => Some(ViewMode::Details),
                        _ => None,
                    };
                    sender.send(Message::SetFolderView(mode));
                },
            ));

        let sender = context.sender();
        let more = icon_button(palette)
            .automation_name("More")
            .content(icons::show(icons::ELLIPSIS, palette.foreground, 16.0))
            .menu(Menu::new(
                [
                    MenuItem::item("all", "Select all"),
                    MenuItem::item("none", "Clear selection"),
                    MenuItem::separator("first"),
                    MenuItem::item("zip", "Compress to zip"),
                    MenuItem::item("extract", "Extract archive"),
                    MenuItem::separator("second"),
                    MenuItem::item("pin", "Pin or unpin folder"),
                    MenuItem::item("terminal", "Open terminal here"),
                    MenuItem::separator("third"),
                    MenuItem::item("delete", "Delete permanently"),
                    MenuItem::separator("fourth"),
                    MenuItem::item("palette", "Command palette"),
                ],
                move |label: String| {
                    let message = match label.as_str() {
                        "Select all" => Message::SelectAll,
                        "Clear selection" => Message::ClearSelection,
                        "Compress to zip" => Message::Compress,
                        "Extract archive" => Message::Extract,
                        "Pin or unpin folder" => Message::TogglePin,
                        "Open terminal here" => Message::OpenTerminal,
                        "Delete permanently" => Message::AskDelete,
                        "Command palette" => Message::Run(Command::Palette),
                        _ => return,
                    };
                    sender.send(message);
                },
            ));

        let hidden = if settings.hidden_button {
            let button = icon_button(palette)
                .automation_name("Show hidden files")
                .on_click(context.callback(move |()| {
                    Message::Change(Box::new(move |s| s.show_hidden = show_hidden))
                }))
                .content(icons::show(icons::EYE, palette.foreground, 16.0))
                .tooltip("Show hidden files");
            chosen(settings.show_hidden, palette.accent_soft, button)
        } else {
            View::empty()
        };
        let details = ghost(palette)
            .height(CONTROL_HEIGHT_MD)
            .automation_name("Details pane")
            .on_click(context.callback(move |()| {
                Message::Change(Box::new(move |s| s.show_details = show_details))
            }))
            .content(row(
                6.0,
                (
                    icons::show(icons::PANEL_RIGHT, palette.foreground, 16.0),
                    label("Details"),
                ),
            ));
        let details = chosen(settings.show_details, palette.accent_soft, details);

        let command = |icon, name, enabled, message: fn() -> Message| {
            tool(context, palette, icon, name, enabled, message)
        };
        let start = row(
            0.0,
            (
                new,
                divider(palette),
                command(icons::SCISSORS, "Cut", some, || Message::Copy { cut: true }),
                command(icons::COPY, "Copy", some, || Message::Copy { cut: false }),
                command(icons::CLIPBOARD_PASTE, "Paste", true, || Message::Paste),
                command(icons::PENCIL, "Rename", count == 1, || Message::Rename),
                command(icons::TRASH, "Move to trash", some, || Message::Trash),
                divider(palette),
                command(icons::UNDO, "Undo", self.can_undo, || Message::Undo),
                command(icons::REDO, "Redo", self.can_redo, || Message::Redo),
                divider(palette),
                sort,
                view,
                more,
            ),
        );
        strip(
            palette,
            44.0,
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    beside(
                        0,
                        ScrollViewer::new()
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Hidden)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .content(start),
                    ),
                    // The view toggles sit at the far end.
                    beside(1, row(SPACE_XS, (hidden, details))),
                )),
        )
    }
}
