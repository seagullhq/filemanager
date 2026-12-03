//! The start page: user folders, pinned folders and drives with their space.

use std::path::Path;

use windows_reactor::*;

use super::sidebar::place_icon;
use super::tabs::folder_label;
use super::theme::{Palette, RADIUS_LG, SPACE_MD, SPACE_SM, SPACE_XL, SPACE_XS};
use super::ui::{caption, ellipsis, heading, usage_bar};
use super::view::Context;
use super::{FileManager, Message, icons};
use crate::fs::format_size;

const TILE_WIDTH: f64 = 260.0;
const ICON_SIZE: f64 = 32.0;
const BODY_WIDTH: f64 = 180.0;

/// How full a drive is.
fn space_bar(used: f64, palette: &Palette) -> View {
    let frame = Border::new()
        .width(BODY_WIDTH)
        .margin(Thickness::xy(0.0, 2.0));
    usage_bar(frame, BODY_WIDTH, 4.0, used, palette)
}

/// The tiles in rows that fit `width`.
fn tiles(key: &str, tiles: Vec<View>, width: f64) -> KeyedView {
    let per_row = ((width / (TILE_WIDTH + SPACE_SM)) as usize).max(1);
    let mut rows: Vec<KeyedView> = Vec::new();
    let mut tiles = tiles.into_iter().peekable();
    while tiles.peek().is_some() {
        let row: Vec<KeyedView> = tiles
            .by_ref()
            .take(per_row)
            .enumerate()
            .map(|(index, tile)| KeyedView::new(index, tile))
            .collect();
        rows.push(KeyedView::new(
            rows.len(),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(SPACE_SM)
                .keyed_children(row),
        ));
    }
    KeyedView::new(
        key,
        StackPanel::new().spacing(SPACE_SM).keyed_children(rows),
    )
}

impl FileManager {
    /// A card that opens a folder.
    fn tile(
        &self,
        context: &Context,
        icon: icons::Icon,
        path: &Path,
        body: impl Into<View>,
    ) -> View {
        let palette = self.palette();
        let path = path.to_path_buf();
        Button::new()
            .width(TILE_WIDTH)
            .min_height(72.0)
            .horizontal_content_alignment(HorizontalAlignment::Left)
            .resource_overrides(
                ResourceOverrides::new()
                    .set("ButtonBackground", palette.card)
                    .set("ButtonBackgroundPointerOver", palette.card_hover)
                    .set("ButtonBackgroundPressed", palette.card_hover)
                    .set("ButtonBorderBrush", palette.subtle_border)
                    .set("ButtonBorderBrushPointerOver", palette.subtle_border)
                    .set("ButtonBorderBrushPressed", palette.subtle_border)
                    .set("ControlCornerRadius", CornerRadius::uniform(RADIUS_LG)),
            )
            .on_click(context.callback(move |()| Message::Go(path.clone())))
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(SPACE_MD)
                    .margin(Thickness::xy(0.0, 6.0))
                    .children((icons::show(icon, palette.accent, ICON_SIZE), body.into())),
            )
    }

    fn folder_tile(
        &self,
        context: &Context,
        icon: icons::Icon,
        label: String,
        path: &Path,
    ) -> View {
        let body = ellipsis()
            .width(BODY_WIDTH)
            .vertical_alignment(VerticalAlignment::Center)
            .text(label);
        self.tile(context, icon, path, body)
    }

    fn drive_tile(&self, context: &Context, path: &Path) -> View {
        let info = self.drive_info.get(path);
        let units = self.store.get().size_units;
        let root = path.display().to_string();
        let letter = root.trim_end_matches('\\');
        let title = match info.and_then(|info| info.name.clone()) {
            Some(name) => format!("{name} ({letter})"),
            // A drive without a name is called as Explorer calls it.
            None => format!("Local disk ({letter})"),
        };
        let body: View = match info.filter(|info| info.total > 0) {
            Some(info) => {
                let used = info.total.saturating_sub(info.free);
                StackPanel::new()
                    .spacing(SPACE_XS)
                    .width(BODY_WIDTH)
                    .children((
                        title,
                        space_bar(used as f64 / info.total as f64, &self.palette()),
                        caption(self.palette().muted).text(format!(
                            "{} free of {}",
                            format_size(info.free, units),
                            format_size(info.total, units)
                        )),
                    ))
            }
            None => title.into(),
        };
        self.tile(context, icons::HARD_DRIVE, path, body)
    }

    pub(super) fn home(&self, context: &Context, width: f64) -> View {
        let section = |title: &str| {
            KeyedView::new(
                format!("heading {title}"),
                heading()
                    .font_size(14.0)
                    .margin(Thickness::new(0.0, SPACE_SM, 0.0, 0.0))
                    .text(title),
            )
        };
        // The room inside the margins of the page.
        let width = width - 2.0 * SPACE_XL;
        let settings = self.store.get();
        // The colours of a button do not follow a change of theme, so the tiles
        // are made anew for each theme.
        let dark = self.palette().dark;
        let folders = self
            .places
            .iter()
            .map(|(name, path)| self.folder_tile(context, place_icon(name), name.to_string(), path))
            .collect();
        let mut page = vec![
            section("Folders"),
            tiles(&format!("folders {dark}"), folders, width),
        ];
        if !settings.pinned.is_empty() {
            let pinned = settings
                .pinned
                .iter()
                .map(|path| self.folder_tile(context, icons::PIN, folder_label(path), path))
                .collect();
            page.push(section("Pinned"));
            page.push(tiles(&format!("pinned {dark}"), pinned, width));
        }
        let drives = self
            .drives
            .iter()
            .map(|path| self.drive_tile(context, path))
            .collect();
        page.push(section("Devices and drives"));
        page.push(tiles(&format!("drives {dark}"), drives, width));
        ScrollViewer::new().content(
            StackPanel::new()
                .spacing(SPACE_SM)
                .margin(Thickness::uniform(SPACE_XL))
                .keyed_children(page),
        )
    }
}
