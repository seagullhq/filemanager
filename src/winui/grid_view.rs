//! The file list as tiles: a grid of icons or thumbnails, or a plain list with
//! one item a row. Only the first items of a folder are built.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows_reactor::*;

use super::icons;
use super::theme::{Palette, RADIUS_LG, brush};
use super::ui::selectable_row;
use super::view::Context;
use super::{FileManager, Message};
use crate::fs::Entry;
use crate::settings::ViewMode;

/// The items built at once. Items past this are not shown.
pub(super) const LIMIT: usize = 2000;
const GAP: f64 = 8.0;
const INSET: f64 = 8.0;
const TILE_WIDTH: f64 = 128.0;
const TILE_HEIGHT: f64 = 148.0;
const THUMBNAIL: f64 = 112.0;
const ROW_HEIGHT: f64 = 30.0;

/// The PNG thumbnail of a file that fits in a square of 128 pixels, or `None` when
/// the system has none. It can be slow, so call it off the user interface thread.
pub(super) fn thumbnail_png(path: &Path) -> Option<Vec<u8>> {
    crate::shell::images::thumbnail(path, 128).ok()
}

impl FileManager {
    /// The visible items as tiles of a grid, or as rows of a list. `thumbs` holds the
    /// thumbnails already made, by path; other items show their icons.
    pub(super) fn tiles(
        &self,
        context: &Context,
        width: f64,
        mode: ViewMode,
        thumbs: &HashMap<PathBuf, EncodedImage>,
    ) -> View {
        if let Some(empty) = self.empty_listing() {
            return empty;
        }
        let palette = self.palette();
        let grid = mode == ViewMode::Grid;
        let per_row = if grid {
            ((width - 2.0 * INSET) / (TILE_WIDTH + GAP))
                .floor()
                .max(1.0) as usize
        } else {
            1
        };
        let shown = &self.visible[..self.visible.len().min(LIMIT)];
        let rows: Vec<KeyedView> = shown
            .chunks(per_row)
            .enumerate()
            .map(|(number, chunk)| {
                let tiles: Vec<KeyedView> = chunk
                    .iter()
                    .map(|&index| {
                        let entry = &self.entries[index];
                        self.entry_tile(context, &palette, entry, mode, thumbs)
                    })
                    .collect();
                KeyedView::new(
                    number,
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(GAP)
                        .keyed_children(tiles),
                )
            })
            .collect();
        ScrollViewer::new()
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(
                StackPanel::new()
                    .spacing(GAP)
                    .margin(Thickness::xy(INSET, INSET))
                    .keyed_children(rows),
            )
    }

    fn entry_tile(
        &self,
        context: &Context,
        palette: &Palette,
        entry: &Entry,
        mode: ViewMode,
        thumbs: &HashMap<PathBuf, EncodedImage>,
    ) -> KeyedView {
        let grid = mode == ViewMode::Grid;
        let colored = self.store.get().colored_icons;
        let selected = self.selection.contains(&entry.path);
        let picture: View = match thumbs.get(&entry.path) {
            Some(image) if grid && !entry.is_dir => Image::new()
                .source_data(image.clone())
                .width(THUMBNAIL)
                .height(THUMBNAIL)
                .into(),
            _ => icons::of_entry(entry, palette, colored, if grid { 48.0 } else { 16.0 }),
        };
        let name = TextBlock::new()
            .text(entry.name.clone())
            .max_lines(if grid { 2 } else { 1 })
            .text_wrapping(TextWrapping::Wrap)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .vertical_alignment(VerticalAlignment::Center);
        let content = if grid {
            StackPanel::new()
                .spacing(6.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children((
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .content(picture),
                    name,
                ))
        } else {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .children((picture, name))
        };
        let (width, height) = if grid {
            (TILE_WIDTH, TILE_HEIGHT)
        } else {
            (self.width.max(240.0) - 2.0 * INSET - GAP, ROW_HEIGHT)
        };
        let path = entry.path.clone();
        let (fill, edge) = if selected {
            (palette.accent_soft, palette.accent)
        } else {
            (Color::transparent(), Color::transparent())
        };
        // The line is always there, so that selecting does not move the content.
        let tile = selectable_row(context, palette, selected, path, width, height)
            .corner_radius(CornerRadius::uniform(RADIUS_LG))
            .background(brush(fill))
            .border_brush(brush(edge))
            .border_thickness(Thickness::uniform(1.0))
            .content(content);
        KeyedView::new(entry.path.to_string_lossy().into_owned(), tile)
    }
}

impl FileManager {
    /// Makes thumbnails of the visible pictures in the background, when the folder
    /// shows tiles. Thumbnails already made are kept.
    pub(super) fn load_thumbnails(&self, context: &ComponentContext<Self>) {
        if self.folder_mode() == ViewMode::Details {
            return;
        }
        let paths: Vec<PathBuf> = self
            .visible
            .iter()
            .take(LIMIT)
            .map(|&index| &self.entries[index])
            .filter(|entry| !entry.is_dir && !self.thumbs.contains_key(&entry.path))
            .map(|entry| entry.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        context.spawn_background(move |_| {
            Message::Thumbnails(
                paths
                    .into_iter()
                    .filter_map(|path| thumbnail_png(&path).map(|bytes| (path, bytes)))
                    .collect(),
            )
        });
    }
}

impl FileManager {
    /// The selected folders, in the order they were selected.
    pub(super) fn selection_folders(&self) -> Vec<PathBuf> {
        if self.drives_shown() {
            return Vec::new();
        }
        self.visible
            .iter()
            .map(|&index| &self.entries[index])
            .filter(|entry| entry.is_dir && self.selection.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// Reads the contents of the selected folders in the background, for the
    /// Miller columns. Folders already read are kept.
    pub(super) fn load_children(&self, context: &ComponentContext<Self>) {
        if self.folder_mode() != ViewMode::Miller {
            return;
        }
        let folders: Vec<PathBuf> = self
            .selection_folders()
            .into_iter()
            .filter(|path| !self.children.contains_key(path))
            .collect();
        if folders.is_empty() {
            return;
        }
        context.spawn_background(move |_| {
            Message::Children(
                folders
                    .into_iter()
                    .filter_map(|path| crate::fs::read_dir(&path).ok().map(|list| (path, list)))
                    .collect(),
            )
        });
    }
}

/// The view of the current folder: the library's choice for it, or the default.
pub(super) fn mode_of(kind: crate::library::ViewKind) -> ViewMode {
    use crate::library::ViewKind;
    match kind {
        ViewKind::Details => ViewMode::Details,
        ViewKind::List => ViewMode::List,
        ViewKind::Grid => ViewMode::Grid,
        ViewKind::Miller => ViewMode::Miller,
    }
}

impl FileManager {
    pub(super) fn folder_mode(&self) -> ViewMode {
        match self.library.view(&self.current) {
            Some(view) => mode_of(view.kind),
            None => self.store.get().view_mode,
        }
    }
}
