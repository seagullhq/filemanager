//! Saved searches for the search panel. The storage and the parsing live in
//! [`crate::search`]; this file only shapes them for the UI.

use crate::search::SavedSearches;

/// The query text of the saved search `name`, if there is one.
pub fn saved_text(saved: &SavedSearches, name: &str) -> Option<String> {
    saved.find(name).map(|item| item.text.clone())
}
