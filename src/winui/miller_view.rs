//! The Miller columns view: the current folder in the first column, then the
//! children of each selected folder in one column after another.

use std::collections::HashMap;
use std::path::PathBuf;

use windows_reactor::*;

use super::grid_view::LIMIT;
use super::icons;
use super::theme::{Palette, brush};
use super::view::Context;
use super::{FileManager, Message};
use crate::fs::Entry;

const GAP: f64 = 8.0;
const INSET: f64 = 8.0;
const COLUMN_WIDTH: f64 = 240.0;
const ROW_HEIGHT: f64 = 28.0;

impl FileManager {
    /// The current folder as the first column, then one column per selected
    /// folder. `children` holds the entries of the selected folders, by path, and
    /// `selected_folders` lists them in the order of their columns. The caller
    /// loads `children` off the user interface thread; a folder missing from it
    /// gets an empty column.
    pub(super) fn miller(
        &self,
        context: &Context,
        children: &HashMap<PathBuf, Vec<Entry>>,
        selected_folders: &[PathBuf],
    ) -> View {
        let palette = self.palette();
        let shown: Vec<&Entry> = self.visible[..self.visible.len().min(LIMIT)]
            .iter()
            .map(|&index| &self.entries[index])
            .collect();
        let mut columns = vec![KeyedView::new(
            "current",
            self.miller_column(context, &palette, &shown, true),
        )];
        for folder in selected_folders {
            let entries: Vec<&Entry> = children
                .get(folder)
                .map(|items| items.iter().take(LIMIT).collect())
                .unwrap_or_default();
            columns.push(KeyedView::new(
                folder.to_string_lossy().into_owned(),
                self.miller_column(context, &palette, &entries, false),
            ));
        }
        ScrollViewer::new()
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(GAP)
                    .margin(Thickness::xy(INSET, INSET))
                    .keyed_children(columns),
            )
    }

    /// One column: a scrollable list of the entries of `folder`.
    fn miller_column(
        &self,
        context: &Context,
        palette: &Palette,
        entries: &[&Entry],
        is_current: bool,
    ) -> View {
        let rows: Vec<KeyedView> = entries
            .iter()
            .map(|entry| self.miller_row(context, palette, entry, is_current))
            .collect();
        ScrollViewer::new()
            .width(COLUMN_WIDTH)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(StackPanel::new().spacing(2.0).keyed_children(rows))
    }

    /// One entry as a row. Folders end with "/". A selected row is highlighted;
    /// clicking sends the same press message as the other views.
    fn miller_row(
        &self,
        context: &Context,
        palette: &Palette,
        entry: &Entry,
        is_current: bool,
    ) -> KeyedView {
        let selected = self.selection.contains(&entry.path);
        let label = if entry.is_dir {
            format!("{}/", entry.name)
        } else {
            entry.name.clone()
        };
        let content = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                icons::of_entry(entry, palette, self.store.get().colored_icons, 16.0),
                TextBlock::new()
                    .text(label)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .vertical_alignment(VerticalAlignment::Center),
            ));
        let sender = context.sender();
        let path = entry.path.clone();
        let row = Border::new()
            .width(COLUMN_WIDTH - 2.0 * INSET)
            .height(ROW_HEIGHT)
            .padding(Thickness::xy(6.0, 4.0))
            .corner_radius(CornerRadius::uniform(4.0))
            .background(brush(if selected {
                palette.active
            } else {
                Color::transparent()
            }))
            .on_pointer_pressed(move |pointer: PointerEventInfo| {
                sender.send(Message::Pressed(path.clone(), pointer));
            })
            .content(content);
        // The current folder's rows and the columns' rows may share a path; the
        // prefix keeps their keys apart.
        let key = format!("{}:{}", is_current, entry.path.to_string_lossy());
        KeyedView::new(key, row)
    }
}
