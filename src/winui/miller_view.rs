//! The Miller columns view: the current folder in the first column, then the
//! children of each selected folder in one column after another.

use std::collections::HashMap;
use std::path::PathBuf;

use windows_reactor::*;

use super::FileManager;
use super::grid_view::LIMIT;
use super::icons;
use super::theme::{CONTROL_HEIGHT_MD, Palette, RADIUS_LG, RADIUS_SM, SPACE_SM, SPACE_XS, brush};
use super::ui::{ellipsis, selectable_row, surface};
use super::view::Context;
use crate::fs::Entry;

const GAP: f64 = SPACE_SM;
const INSET: f64 = SPACE_SM;
const COLUMN_WIDTH: f64 = 240.0;
/// A row fits inside the padding and the line of its column.
const ROW_WIDTH: f64 = COLUMN_WIDTH - 2.0 * (SPACE_XS + 1.0);
/// The width of a row inside its own padding.
const CONTENT_WIDTH: f64 = ROW_WIDTH - 12.0;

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
        surface(RADIUS_LG, brush(palette.card), brush(palette.subtle_border))
            .width(COLUMN_WIDTH)
            .padding(Thickness::uniform(SPACE_XS))
            .content(
                ScrollViewer::new()
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .content(StackPanel::new().spacing(2.0).keyed_children(rows)),
            )
    }

    /// One entry as a row. Folders end with a chevron. A selected row is highlighted;
    /// clicking sends the same press message as the other views.
    fn miller_row(
        &self,
        context: &Context,
        palette: &Palette,
        entry: &Entry,
        is_current: bool,
    ) -> KeyedView {
        let selected = self.selection.contains(&entry.path);
        let chevron = if entry.is_dir {
            icons::show(icons::CHEVRON_RIGHT, palette.text_tertiary, 12.0)
        } else {
            View::empty()
        };
        let content = Grid::new()
            .width(CONTENT_WIDTH)
            .columns([
                GridLength::Pixel(24.0),
                GridLength::STAR,
                GridLength::Pixel(12.0),
            ])
            .children((
                Border::new()
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(icons::of_entry(
                        entry,
                        palette,
                        self.store.get().colored_icons,
                        16.0,
                    )),
                ellipsis()
                    .grid_column(1)
                    .text(entry.name.clone())
                    .vertical_alignment(VerticalAlignment::Center),
                Border::new()
                    .grid_column(2)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(chevron),
            ));
        let row = selectable_row(
            context,
            palette,
            selected,
            entry.path.clone(),
            ROW_WIDTH,
            CONTROL_HEIGHT_MD,
        )
        .corner_radius(CornerRadius::uniform(RADIUS_SM))
        .background(brush(if selected {
            palette.accent_soft
        } else {
            Color::transparent()
        }))
        .content(content);
        // The current folder's rows and the columns' rows may share a path; the
        // prefix keeps their keys apart.
        let key = format!("{}:{}", is_current, entry.path.to_string_lossy());
        KeyedView::new(key, row)
    }
}
