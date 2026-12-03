//! The background index: following the settings and reporting its state.

use std::time::Duration;

use windows_reactor::*;

use super::{FileManager, Message};

impl FileManager {
    /// Starts, updates or stops the index to match the settings.
    pub(super) fn apply_index(&mut self, context: &ComponentContext<Self>) {
        let settings = self.store.get();
        if !settings.index_enabled {
            self.index = None;
            return;
        }
        let options = crate::index::Options {
            content_bytes: settings.content_limit_mb << 20,
            include_hidden: settings.show_hidden || settings.search_hidden,
            include_system: settings.show_system,
            skip_common: settings.search_skip_common,
        };
        let roots = settings.indexed_roots.clone();
        match &self.index {
            Some(index) => {
                index.set_options(options);
                index.set_roots(roots);
            }
            None => {
                self.index = Some(crate::index::service::IndexService::start(roots, options));
            }
        }
        self.tick_index(context);
    }

    /// Schedules a status refresh while any indexed folder is not ready.
    pub(super) fn tick_index(&mut self, context: &ComponentContext<Self>) {
        let Some(index) = &self.index else { return };
        if self.index_ticking {
            return;
        }
        let status = index.status();
        let busy = status.pending > 0
            || status.roots.len() < self.store.get().indexed_roots.len()
            || status.roots.iter().any(|(_, state)| {
                !matches!(
                    state,
                    crate::index::RootState::Ready | crate::index::RootState::Failed(_)
                )
            });
        if busy {
            self.index_ticking = true;
            context.spawn_background(move |_| {
                std::thread::sleep(Duration::from_secs(1));
                Message::IndexTick
            });
        }
    }

    /// One line about the index for the settings page.
    pub(super) fn index_status_text(&self) -> String {
        use crate::index::RootState;
        let Some(index) = &self.index else {
            return "Index off".into();
        };
        let status = index.status();
        for (root, state) in &status.roots {
            match state {
                RootState::Crawling { done } => {
                    return format!("Indexing {}… {done} items", root.display());
                }
                RootState::Reconciling { done } => {
                    return format!("Updating {}… {done} items", root.display());
                }
                _ => {}
            }
        }
        if let Some((root, RootState::Failed(error))) = status
            .roots
            .iter()
            .find(|(_, state)| matches!(state, RootState::Failed(_)))
        {
            return format!("Indexing {} failed: {error}", root.display());
        }
        match status.roots.len() {
            0 => "Index on: no folders".into(),
            1 => "Index ready: 1 folder".into(),
            n => format!("Index ready: {n} folders"),
        }
    }
}
