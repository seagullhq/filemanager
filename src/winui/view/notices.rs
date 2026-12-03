//! The bars above the folder: the name field, errors, conflicts, jobs and search.

use windows_reactor::*;

use super::Context;
use crate::fs;
use crate::ops::Decision;
use crate::winui::theme::{RADIUS_MD, SPACE_MD, SPACE_SM, SPACE_XS, brush};
use crate::winui::ui::{button, label, row, surface};
use crate::winui::{FileManager, Message, Naming};

impl FileManager {
    /// The name field, errors, conflicts, jobs and the search state.
    pub(super) fn bars(&self, context: &Context) -> View {
        let palette = self.palette();
        let card = |content: View| -> View {
            surface(RADIUS_MD, brush(palette.card), brush(palette.subtle_border))
                .padding(Thickness::xy(SPACE_MD, SPACE_SM))
                .content(content)
        };
        let mut bars: Vec<KeyedView> = Vec::new();
        if let Some((naming, name)) = &self.naming {
            let title = match naming {
                Naming::Folder => "New folder",
                Naming::File => "New file",
                Naming::Rename(_) => "Rename to",
                Naming::Select => "Select names matching",
            };
            bars.push(KeyedView::new(
                "name",
                card(row(
                    SPACE_SM,
                    (
                        label(title),
                        TextBox::new()
                            .element_ref(&self.name_field)
                            .width(320.0)
                            .text(name.clone())
                            .on_text_changed(context.callback(Message::NameChanged)),
                        button(context, "OK", true, || Message::ConfirmName),
                        button(context, "Cancel", true, || Message::CancelName),
                    ),
                )),
            ));
        }
        // The status bar shows errors; without it they get their own bar.
        if let Some(error) = &self.error
            && !self.store.get().show_status_bar
        {
            bars.push(KeyedView::new(
                "error",
                InfoBar::new()
                    .severity(InfoBarSeverity::Error)
                    .message(error.clone())
                    .is_open(true)
                    .is_closable(true)
                    .on_closed(context.callback(|()| Message::DismissError)),
            ));
        }
        if let Some((path, _)) = &self.conflict {
            let answer = |label, decision: Option<Decision>| {
                button(context, label, true, move || Message::Answer(decision))
            };
            bars.push(KeyedView::new(
                "conflict",
                card(StackPanel::new().spacing(SPACE_XS).children((
                    format!("\"{path}\" already exists. Replaced items go to the trash."),
                    row(
                        SPACE_SM,
                        (
                            answer("Replace", Some(Decision::Replace)),
                            answer("Skip", Some(Decision::Skip)),
                            answer("Keep both", Some(Decision::KeepBoth)),
                            answer("Cancel", None),
                        ),
                    ),
                ))),
            ));
        }
        for (position, job) in self.jobs.iter().enumerate() {
            let id = job.id;
            let (done, total) = job.control.progress();
            let paused = job.control.is_paused();
            let state = if job.control.is_cancelled() {
                "cancelling".to_string()
            } else if paused {
                "paused".to_string()
            } else if position > 0 {
                "waiting".to_string()
            } else if let Some(percent) = (done.min(total) * 100).checked_div(total) {
                let units = self.store.get().size_units;
                format!(
                    "{percent}% ({} of {})",
                    fs::format_size(done, units),
                    fs::format_size(total, units)
                )
            } else {
                "working".to_string()
            };
            bars.push(KeyedView::new(
                id,
                card(row(
                    SPACE_SM,
                    (
                        label(format!("{}: {state}", job.label)),
                        button(
                            context,
                            if paused { "Resume" } else { "Pause" },
                            true,
                            move || Message::TogglePause(id),
                        ),
                        button(context, "Cancel job", true, move || Message::Cancel(id)),
                    ),
                )),
            ));
        }
        if let Some(search) = &self.search {
            let count = self.entries.len();
            let state = if search.running {
                "searching…"
            } else if count >= self.store.get().search_limit {
                "stopped at the result limit"
            } else {
                "done"
            };
            bars.push(KeyedView::new(
                "search",
                card(row(
                    SPACE_SM,
                    (
                        label(format!(
                            "Results for \"{}\" in subfolders: {count}, {state}",
                            search.text
                        )),
                        button(context, "Close search", true, || Message::EndSearch),
                    ),
                )),
            ));
        }
        if bars.is_empty() {
            return View::empty();
        }
        StackPanel::new()
            .spacing(SPACE_XS)
            .margin(Thickness::xy(SPACE_MD, SPACE_SM))
            .keyed_children(bars)
    }
}
