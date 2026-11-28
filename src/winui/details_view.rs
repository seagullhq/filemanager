//! The pane with the properties and a preview of the selected item.

use std::time::SystemTime;

use windows_reactor::*;

use super::theme::brush;
use super::view::{Context, button};
use super::{FileManager, Message, icons};
use crate::details::Preview;
use crate::fs::{format_date, format_size, kind_label};

fn property(key: &str, value: String) -> KeyedView {
    KeyedView::new(
        key,
        StackPanel::new().children((
            TextBlock::new().text(key).font_size(12.0).opacity(0.65),
            TextBlock::new()
                .text(value)
                .text_wrapping(TextWrapping::Wrap),
        )),
    )
}

impl FileManager {
    pub(super) fn details(&self, context: &Context) -> View {
        let settings = self.store.get();
        let (Some(pane), Some(entry)) = (&self.pane, self.lead_entry()) else {
            let muted = self.palette().muted;
            return StackPanel::new()
                .spacing(12.0)
                .margin(Thickness::new(12.0, 48.0, 12.0, 0.0))
                .children((
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .content(icons::show(icons::INFO, muted, 40.0)),
                    TextBlock::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .text_wrapping(TextWrapping::Wrap)
                        .foreground(brush(muted))
                        .text("Select one item to see its details."),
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
        let mut items = vec![
            KeyedView::new(
                "title",
                StackPanel::new().spacing(8.0).children((
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .content(icons::of_entry(
                            entry,
                            &self.palette(),
                            settings.colored_icons,
                            48.0,
                        )),
                    TextBlock::new()
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .text_wrapping(TextWrapping::Wrap)
                        .is_text_selection_enabled(true)
                        .text(entry.name.clone()),
                )),
            ),
            property("Type", kind_label(entry)),
            property("Location", entry.path.display().to_string()),
            property("Size", size),
        ];
        match &pane.details {
            None => items.push(property("Details", "Loading…".into())),
            Some(Err(error)) => items.push(property("Error", error.clone())),
            Some(Ok(info)) => {
                if let Some(target) = &info.link_target {
                    items.push(property("Link to", target.display().to_string()));
                }
                items.push(property("Created", date(info.created)));
                items.push(property("Modified", date(info.modified)));
                items.push(property("Accessed", date(info.accessed)));
                let read_only = if info.read_only { "Yes" } else { "No" };
                items.push(property("Read only", read_only.into()));
                if !entry.is_dir {
                    items.push(match &pane.checksum {
                        Some(sum) => property("SHA-256", sum.clone()),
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
                        Preview::Text(text) | Preview::Hex(text) => items.push(KeyedView::new(
                            "preview",
                            TextBlock::new().text(text.replace('\t', "    ")),
                        )),
                        Preview::Image(path) => {
                            if let Ok(image) = Image::new().source_file(path) {
                                items.push(KeyedView::new("image", image.max_height(300.0)));
                            }
                        }
                        Preview::None => {}
                    }
                }
            }
        }
        ScrollViewer::new().content(
            StackPanel::new()
                .spacing(10.0)
                .margin(Thickness::uniform(12.0))
                .keyed_children(items),
        )
    }
}
