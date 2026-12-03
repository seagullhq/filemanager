//! Text for the interface in English and Italian. The language is either the
//! Windows user locale or a language the user chose.
//!
//! Every key is looked up in the chosen language first and then in English.
//! A key missing from both is returned as it is, so a missing text shows its key.

use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

/// A language the interface has text for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Italian,
}

/// The language setting: follow Windows or use a chosen one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageChoice {
    #[default]
    System,
    Chosen(Language),
}

/// One table row: a key and its text.
pub type Table = &'static [(&'static str, &'static str)];

impl Language {
    /// Reads a language from a tag such as `it-IT` or `en_US`. Other languages give `None`.
    pub fn from_tag(tag: &str) -> Option<Language> {
        let primary = tag.split(['-', '_']).next()?.to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Language::English),
            "it" => Some(Language::Italian),
            _ => None,
        }
    }

    /// The short code of the language, for settings files.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Italian => "it",
        }
    }
}

/// The language of the Windows user locale. Locales without text give English.
pub fn system_language() -> Language {
    // Windows writes the locale name, such as "it-IT", into the buffer and
    // returns its length including the terminating zero.
    let mut buffer = [0u16; 85];
    let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 1 {
        return Language::English;
    }
    let name = String::from_utf16_lossy(&buffer[..length as usize - 1]);
    Language::from_tag(&name).unwrap_or(Language::English)
}

/// The text table of the Windows user locale: Italian for `it-*`, English otherwise.
pub fn current_language() -> Table {
    table(system_language())
}

/// The language to use for a setting.
pub fn resolve(choice: LanguageChoice) -> Language {
    match choice {
        LanguageChoice::System => system_language(),
        LanguageChoice::Chosen(language) => language,
    }
}

/// The text for a key in a language, English when the language lacks the key.
/// A key that no table has is returned unchanged.
pub fn text(language: Language, key: &'static str) -> &'static str {
    lookup(table(language), key)
        .or_else(|| lookup(ENGLISH, key))
        .unwrap_or(key)
}

fn table(language: Language) -> Table {
    match language {
        Language::English => ENGLISH,
        Language::Italian => ITALIAN,
    }
}

fn lookup(table: Table, key: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(entry, _)| *entry == key)
        .map(|(_, text)| *text)
}

/// The English texts. The command keys hold the labels that `Command::label`
/// returns in `winui/commands.rs`; keep the two in step when a label changes.
pub const ENGLISH: Table = &[
    ("command.open", "Open"),
    ("command.open_in_new_tab", "Open in a new tab"),
    ("command.back", "Back"),
    ("command.forward", "Forward"),
    ("command.up", "Up one level"),
    ("command.refresh", "Refresh"),
    ("command.edit_address", "Edit address"),
    ("command.filter", "Filter by name"),
    ("command.search_subfolders", "Search subfolders"),
    ("command.palette", "Command palette"),
    ("command.new_tab", "New tab"),
    ("command.close_tab", "Close tab"),
    ("command.reopen_tab", "Reopen closed tab"),
    ("command.next_tab", "Next tab"),
    ("command.previous_tab", "Previous tab"),
    ("command.new_folder", "New folder"),
    ("command.new_file", "New file"),
    ("command.rename", "Rename"),
    ("command.cut", "Cut"),
    ("command.copy", "Copy"),
    ("command.paste", "Paste"),
    ("command.copy_path", "Copy path"),
    ("command.duplicate", "Duplicate"),
    ("command.compress", "Compress to zip"),
    ("command.extract", "Extract archive"),
    ("command.trash", "Move to trash"),
    ("command.delete", "Delete permanently"),
    ("command.undo", "Undo"),
    ("command.redo", "Redo"),
    ("command.select_all", "Select all"),
    ("command.select_pattern", "Select by pattern"),
    ("command.invert_selection", "Invert selection"),
    ("command.toggle_hidden", "Show or hide hidden files"),
    ("command.toggle_sidebar", "Show or hide sidebar"),
    ("command.toggle_details", "Show or hide details"),
    ("command.properties", "Properties"),
    ("command.terminal", "Open terminal here"),
    ("command.pin", "Pin or unpin folder"),
    ("command.folder_sizes", "Calculate folder sizes"),
    ("command.play_pause", "Play or pause audio"),
    ("command.stop_audio", "Stop audio"),
    ("command.settings", "Settings"),
    ("command.clear_recent", "Clear recent folders"),
    ("command.open_with", "Open with"),
    ("command.eject", "Eject drive"),
];

/// The Italian texts, with the same keys as `ENGLISH`.
pub const ITALIAN: Table = &[
    ("command.open", "Apri"),
    ("command.open_in_new_tab", "Apri in una nuova scheda"),
    ("command.back", "Indietro"),
    ("command.forward", "Avanti"),
    ("command.up", "Livello superiore"),
    ("command.refresh", "Aggiorna"),
    ("command.edit_address", "Modifica indirizzo"),
    ("command.filter", "Filtra per nome"),
    ("command.search_subfolders", "Cerca nelle sottocartelle"),
    ("command.palette", "Tavolozza dei comandi"),
    ("command.new_tab", "Nuova scheda"),
    ("command.close_tab", "Chiudi scheda"),
    ("command.reopen_tab", "Riapri scheda chiusa"),
    ("command.next_tab", "Scheda successiva"),
    ("command.previous_tab", "Scheda precedente"),
    ("command.new_folder", "Nuova cartella"),
    ("command.new_file", "Nuovo file"),
    ("command.rename", "Rinomina"),
    ("command.cut", "Taglia"),
    ("command.copy", "Copia"),
    ("command.paste", "Incolla"),
    ("command.copy_path", "Copia percorso"),
    ("command.duplicate", "Duplica"),
    ("command.compress", "Comprimi in zip"),
    ("command.extract", "Estrai archivio"),
    ("command.trash", "Sposta nel cestino"),
    ("command.delete", "Elimina definitivamente"),
    ("command.undo", "Annulla"),
    ("command.redo", "Ripeti"),
    ("command.select_all", "Seleziona tutto"),
    ("command.select_pattern", "Seleziona per modello"),
    ("command.invert_selection", "Inverti selezione"),
    ("command.toggle_hidden", "Mostra o nascondi file nascosti"),
    ("command.toggle_sidebar", "Mostra o nascondi barra laterale"),
    ("command.toggle_details", "Mostra o nascondi dettagli"),
    ("command.properties", "Proprietà"),
    ("command.terminal", "Apri terminale qui"),
    ("command.pin", "Fissa o rimuovi cartella"),
    ("command.folder_sizes", "Calcola dimensioni cartelle"),
    ("command.play_pause", "Riproduci o metti in pausa l'audio"),
    ("command.stop_audio", "Ferma audio"),
    ("command.settings", "Impostazioni"),
    ("command.clear_recent", "Cancella cartelle recenti"),
    ("command.open_with", "Apri con"),
    ("command.eject", "Espelli unità"),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn keys(table: Table) -> BTreeSet<&'static str> {
        table.iter().map(|(key, _)| *key).collect()
    }

    #[test]
    fn both_tables_have_the_same_keys() {
        assert_eq!(keys(ENGLISH), keys(ITALIAN));
    }

    #[test]
    fn keys_are_unique_and_texts_are_not_empty() {
        for table in [ENGLISH, ITALIAN] {
            assert_eq!(keys(table).len(), table.len(), "duplicate key");
            assert!(table.iter().all(|(_, text)| !text.trim().is_empty()));
        }
    }

    #[test]
    fn there_is_a_key_for_each_of_the_43_commands() {
        // The enum `Command` in winui/commands.rs has 45 variants.
        assert_eq!(ENGLISH.len(), 45);
        assert!(ENGLISH.iter().all(|(key, _)| key.starts_with("command.")));
    }

    #[test]
    fn lookup_uses_the_language_then_english() {
        assert_eq!(text(Language::Italian, "command.copy"), "Copia");
        assert_eq!(text(Language::English, "command.copy"), "Copy");
        assert_eq!(text(Language::Italian, "missing.key"), "missing.key");
    }

    #[test]
    fn tags_pick_a_language() {
        assert_eq!(Language::from_tag("it-IT"), Some(Language::Italian));
        assert_eq!(Language::from_tag("en_US"), Some(Language::English));
        assert_eq!(Language::from_tag("de-DE"), None);
        assert_eq!(Language::from_tag(""), None);
    }

    #[test]
    fn every_english_key_exists_in_italian() {
        for (key, _) in ENGLISH {
            assert!(lookup(ITALIAN, key).is_some(), "missing Italian key {key}");
        }
    }

    #[test]
    fn a_few_keys_have_the_right_text_in_both_tables() {
        assert_eq!(text(Language::English, "command.open"), "Open");
        assert_eq!(text(Language::Italian, "command.open"), "Apri");
        assert_eq!(text(Language::English, "command.eject"), "Eject drive");
        assert_eq!(text(Language::Italian, "command.eject"), "Espelli unità");
        assert_eq!(text(Language::Italian, "command.settings"), "Impostazioni");
    }

    #[test]
    fn current_language_is_one_of_the_two_tables() {
        let table = current_language();
        assert!(table == ENGLISH || table == ITALIAN);
    }

    #[test]
    fn chosen_language_wins_over_the_system() {
        assert_eq!(
            resolve(LanguageChoice::Chosen(Language::Italian)),
            Language::Italian
        );
    }
}
