//! Which items are selected. Paths, not row numbers, so that sorting and
//! refreshing keep the selection.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct Selection {
    items: HashSet<PathBuf>,
    /// Where a range starts.
    anchor: Option<PathBuf>,
    /// The item that the keyboard is on.
    lead: Option<PathBuf>,
}

impl Selection {
    pub fn contains(&self, path: &Path) -> bool {
        self.items.contains(path)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn lead(&self) -> Option<&Path> {
        self.lead.as_deref()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Selects only `path`.
    pub fn select(&mut self, path: &Path) {
        self.set([path.to_path_buf()]);
    }

    /// Replaces the selection.
    pub fn set(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        self.clear();
        for path in paths {
            self.anchor.get_or_insert_with(|| path.clone());
            self.lead = Some(path.clone());
            self.items.insert(path);
        }
    }

    /// Adds or removes one item (Ctrl+click).
    pub fn toggle(&mut self, path: &Path) {
        if !self.items.remove(path) {
            self.items.insert(path.to_path_buf());
        }
        self.anchor = Some(path.to_path_buf());
        self.lead = Some(path.to_path_buf());
    }

    /// Selects from the anchor to `path` in the displayed `order` (Shift+click).
    /// `keep` adds the range to the current selection.
    pub fn extend_to(&mut self, order: &[&Path], path: &Path, keep: bool) {
        let position = |wanted: &Path| order.iter().position(|item| *item == wanted);
        let Some(end) = position(path) else { return };
        let start = self.anchor.as_deref().and_then(position).unwrap_or(end);
        if !keep {
            self.items.clear();
        }
        self.items.extend(
            order[start.min(end)..=start.max(end)]
                .iter()
                .map(|item| item.to_path_buf()),
        );
        self.anchor = Some(order[start].to_path_buf());
        self.lead = Some(path.to_path_buf());
    }

    pub fn select_all(&mut self, order: &[&Path]) {
        self.items = order.iter().map(|item| item.to_path_buf()).collect();
        self.anchor = order.first().map(|item| item.to_path_buf());
        self.lead = order.last().map(|item| item.to_path_buf());
    }

    /// Selects the displayed items that were not selected, and only those.
    pub fn invert(&mut self, order: &[&Path]) {
        let others: Vec<_> = order
            .iter()
            .filter(|path| !self.contains(path))
            .map(|path| path.to_path_buf())
            .collect();
        self.set(others);
    }

    /// Drops the items that are not displayed anymore.
    pub fn retain(&mut self, order: &[&Path]) {
        let shown: HashSet<&Path> = order.iter().copied().collect();
        self.items.retain(|path| shown.contains(path.as_path()));
        let gone = |path: &mut PathBuf| !shown.contains(path.as_path());
        self.anchor.take_if(gone);
        self.lead.take_if(gone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &str) -> Vec<&Path> {
        names.split(' ').map(Path::new).collect()
    }

    fn selected(selection: &Selection) -> String {
        let mut names: Vec<_> = selection
            .items
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        names.sort();
        names.join(" ")
    }

    #[test]
    fn ranges_start_at_the_anchor() {
        let order = paths("a b c d e");
        let mut selection = Selection::default();
        selection.select(order[2]);
        selection.extend_to(&order, order[4], false);
        assert_eq!(selected(&selection), "c d e");
        selection.extend_to(&order, order[0], false);
        assert_eq!(selected(&selection), "a b c");
    }

    #[test]
    fn toggle_and_additive_range() {
        let order = paths("a b c d e");
        let mut selection = Selection::default();
        selection.select(order[0]);
        selection.toggle(order[3]);
        selection.extend_to(&order, order[4], true);
        assert_eq!(selected(&selection), "a d e");
        selection.toggle(order[0]);
        assert_eq!(selected(&selection), "d e");
    }

    #[test]
    fn inverting_swaps_the_selected_items() {
        let order = paths("a b c");
        let mut selection = Selection::default();
        selection.select(order[1]);
        selection.invert(&order);
        assert_eq!(selected(&selection), "a c");
    }

    #[test]
    fn survives_reordering_and_forgets_removed_items() {
        let mut selection = Selection::default();
        selection.select_all(&paths("a b c"));
        selection.retain(&paths("c a"));
        assert_eq!(selected(&selection), "a c");
        assert_eq!(selection.lead(), Some(Path::new("c")));
        selection.retain(&paths("a"));
        assert_eq!(selection.lead(), None);
    }
}
