//! The status bar and the dialog that asks questions.

use windows_reactor::*;

use super::Context;
use crate::fs;
use crate::winui::tabs::folder_label;
use crate::winui::theme::{CONTROL_HEIGHT_SM, Palette, SPACE_MD, brush};
use crate::winui::ui::{beside, caption, edged};
use crate::winui::{Confirm, FileManager, Message, features};

impl FileManager {
    pub(super) fn status(&self, palette: &Palette) -> View {
        let units = self.store.get().size_units;
        let count = match self.visible.len() {
            _ if fs::is_home_page(&self.current) => format!("{} drives", self.drives.len()),
            1 => "1 item".to_string(),
            n => format!("{n} items"),
        };
        let selected = match self.lead_entry() {
            _ if self.selection.is_empty() => String::new(),
            Some(entry) if self.selection.len() == 1 && entry.is_dir => {
                format!("    {}", entry.name)
            }
            Some(entry) if self.selection.len() == 1 => {
                let snippet = self
                    .search
                    .as_ref()
                    .and_then(|search| search.snippets.get(&entry.path))
                    .map(|(line, text)| format!("    Line {line}: {text}"))
                    .unwrap_or_default();
                format!(
                    "    {} ({}){snippet}",
                    entry.name,
                    fs::format_size(entry.size, units)
                )
            }
            _ => format!("    {} selected", self.selection.len()),
        };
        let count = match self.drop_folder() {
            Some(folder) if !self.dragging.is_empty() => format!(
                "Drop {} item(s) into {}",
                self.dragging.len(),
                folder_label(folder)
            ),
            _ => format!("{count}{selected}"),
        };
        let text = |text: String, color| {
            caption(color)
                .vertical_alignment(VerticalAlignment::Center)
                .max_lines(1)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .text(text)
        };
        edged(palette.subtle_border, Thickness::new(0.0, 1.0, 0.0, 0.0))
            .height(CONTROL_HEIGHT_SM)
            .padding(Thickness::xy(SPACE_MD, 0.0))
            .background(brush(palette.surface))
            .content(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        beside(0, text(count, palette.muted)),
                        beside(1, text(self.error.clone().unwrap_or_default(), palette.red)),
                    )),
            )
    }

    pub(super) fn dialog(&self, context: &Context) -> View {
        let (title, primary, secondary, body): (String, &str, Option<&str>, View) =
            match &self.confirm {
                Some(Confirm::Setting(risk)) => (
                    risk.question.into(),
                    "Cancel",
                    Some(risk.confirm),
                    risk.consequence.to_string().into(),
                ),
                Some(Confirm::Trash(paths)) => (
                    "Move to trash?".into(),
                    "Cancel",
                    Some("Move to trash"),
                    format!("{} item(s)", paths.len()).into(),
                ),
                Some(Confirm::Delete(paths)) => (
                    "Delete permanently?".into(),
                    "Cancel",
                    Some("Delete"),
                    format!("{} item(s). This cannot be undone.", paths.len()).into(),
                ),
                Some(Confirm::SavedSearch) => (
                    "Saved search".into(),
                    "Cancel",
                    Some("Run"),
                    self.saved_search_view(context),
                ),
                Some(Confirm::Recycle) => (
                    "Recycle Bin".into(),
                    "Cancel",
                    Some("Restore matching"),
                    self.bin_view(context),
                ),
                Some(Confirm::Secure(paths)) => (
                    "Delete securely?".into(),
                    "Cancel",
                    Some("Delete securely"),
                    features::secure_text(paths.len()).into(),
                ),
                Some(Confirm::Remote) => (
                    "Server".into(),
                    "Cancel",
                    Some(if self.remote.is_some() {
                        "Open"
                    } else {
                        "Connect"
                    }),
                    self.remote_fields(context),
                ),
                Some(Confirm::Library(path)) => (
                    format!("Tags and comment: {}", path.display()),
                    "Cancel",
                    Some("Save"),
                    self.library_fields(context),
                ),
                Some(Confirm::Panel(panel)) => (
                    panel.title.clone(),
                    "Close",
                    panel.action.as_ref().map(|(label, _)| *label),
                    features::panel_view(panel),
                ),
                None => (String::new(), "Cancel", None, String::new().into()),
            };
        // The first button has the keyboard, so that one cancels: Enter must not
        // confirm a deletion.
        let mut dialog = ContentDialog::new()
            .is_open(self.confirm.is_some())
            .title(title)
            .primary_button_text(primary);
        if let Some(text) = secondary {
            dialog = dialog.secondary_button_text(text);
        }
        dialog
            .on_closed(context.callback(Message::DialogClosed))
            .content(body)
    }
}
