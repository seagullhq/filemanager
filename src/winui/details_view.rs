//! The pane with the properties and a preview of the selected item.

use std::time::SystemTime;

use windows_reactor::*;

use super::theme::{Palette, RADIUS_LG, SPACE_MD, SPACE_SM, brush};
use super::ui::{button, caption, empty_state, heading, surface};
use super::view::Context;
use super::{FileManager, Message, icons};
use crate::details::Preview;
use crate::fs::{format_date, format_size, kind_label};

fn property(palette: &Palette, key: &str, value: String) -> KeyedView {
    KeyedView::new(
        key,
        StackPanel::new().children((
            caption(palette.muted).text(key),
            TextBlock::new()
                .font_size(13.0)
                .text(value)
                .text_wrapping(TextWrapping::Wrap),
        )),
    )
}

/// A raised block of the pane.
fn card(palette: &Palette, key: &str, content: impl Into<View>) -> KeyedView {
    KeyedView::new(
        key,
        surface(RADIUS_LG, brush(palette.card), brush(palette.subtle_border))
            .padding(Thickness::uniform(SPACE_MD))
            .content(content),
    )
}

impl FileManager {
    pub(super) fn details(&self, context: &Context) -> View {
        let settings = self.store.get();
        let palette = self.palette();
        let (Some(pane), Some(entry)) = (&self.pane, self.lead_entry()) else {
            return Border::new()
                .background(brush(palette.surface))
                .content(empty_state(
                    &palette,
                    icons::INFO,
                    "No details",
                    "Select one item to see its details.",
                ));
        };
        let date = |time: Option<SystemTime>| {
            time.map(|time| format_date(time, settings.relative_dates, settings.date_style))
                .unwrap_or_else(|| "Unknown".into())
        };
        let units = settings.size_units;
        let size = match (entry.is_dir, pane.folder_size) {
            (false, _) => format_size(entry.size, units),
            (true, Some((bytes, files))) => {
                format!("{} in {files} files", format_size(bytes, units))
            }
            (true, None) if entry.is_link => "Not counted for links".into(),
            (true, None) => "Calculating…".into(),
        };
        let title = StackPanel::new().spacing(SPACE_SM).children((
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .content(icons::of_entry(
                    entry,
                    &palette,
                    settings.colored_icons,
                    48.0,
                )),
            heading()
                .font_size(14.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .text_wrapping(TextWrapping::Wrap)
                .is_text_selection_enabled(true)
                .text(entry.name.clone()),
        ));
        let mut properties = vec![
            property(&palette, "Type", kind_label(entry)),
            property(&palette, "Location", entry.path.display().to_string()),
            property(&palette, "Size", size),
        ];
        let mut preview: Option<KeyedView> = None;
        match &pane.details {
            None => properties.push(property(&palette, "Details", "Loading…".into())),
            Some(Err(error)) => properties.push(property(&palette, "Error", error.clone())),
            Some(Ok(info)) => {
                if let Some(target) = &info.link_target {
                    properties.push(property(&palette, "Link to", target.display().to_string()));
                }
                properties.push(property(&palette, "Created", date(info.created)));
                properties.push(property(&palette, "Modified", date(info.modified)));
                properties.push(property(&palette, "Accessed", date(info.accessed)));
                let read_only = if info.read_only { "Yes" } else { "No" };
                properties.push(property(&palette, "Read only", read_only.into()));
                if !entry.is_dir {
                    properties.push(match &pane.checksum {
                        Some(sum) => property(&palette, "SHA-256", sum.clone()),
                        None => KeyedView::new(
                            "checksum",
                            button(context, "Compute SHA-256", true, || {
                                Message::ComputeChecksum
                            }),
                        ),
                    });
                }
                if settings.show_preview {
                    match &info.preview {
                        Preview::Text(text) | Preview::Hex(text) => {
                            preview = Some(card(
                                &palette,
                                "preview",
                                TextBlock::new().text(text.replace('\t', "    ")),
                            ));
                        }
                        Preview::Image(path) => {
                            if let Ok(image) = Image::new().source_file(path) {
                                preview = Some(card(&palette, "image", image.max_height(300.0)));
                            }
                        }
                        Preview::None => {}
                    }
                }
            }
        }
        let mut items = vec![
            card(&palette, "title", title),
            card(
                &palette,
                "properties",
                StackPanel::new()
                    .spacing(SPACE_SM)
                    .keyed_children(properties),
            ),
        ];
        items.extend(preview);
        Border::new().background(brush(palette.surface)).content(
            ScrollViewer::new().content(
                StackPanel::new()
                    .spacing(SPACE_SM)
                    .margin(Thickness::uniform(SPACE_MD))
                    .keyed_children(items),
            ),
        )
    }
}
