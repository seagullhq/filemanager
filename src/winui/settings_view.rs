//! The settings page.

use std::collections::BTreeMap;

use windows_reactor::*;

use super::commands::{Command, PALETTE};
use super::theme::brush;
use super::view::{Context, button, ghost};
use super::{FileManager, Message};
use crate::fs::{DateStyle, NameOrder, SizeUnits};
use crate::settings::{
    Accent, BackspaceKey, ConflictChoice, FilterMatch, NewTabFolder, Settings, StartFolder,
    ThemeChoice, ViewMode,
};
use crate::terminal::TerminalChoice;

/// A question that a setting asks before it takes a value that can lose data.
#[derive(Clone, Copy)]
pub struct Risk {
    pub question: &'static str,
    pub consequence: &'static str,
    pub confirm: &'static str,
    pub apply: fn(&mut Settings),
}

/// An on/off setting. `risk` names the value that needs a confirmation.
struct Switch {
    title: &'static str,
    field: fn(&mut Settings) -> &mut bool,
    risk: Option<(bool, Risk)>,
}

const fn switch(title: &'static str, field: fn(&mut Settings) -> &mut bool) -> Switch {
    Switch {
        title,
        field,
        risk: None,
    }
}

const fn risky(
    title: &'static str,
    field: fn(&mut Settings) -> &mut bool,
    value: bool,
    risk: Risk,
) -> Switch {
    Switch {
        title,
        field,
        risk: Some((value, risk)),
    }
}

const RESTORE: Risk = Risk {
    question: "Restore the default settings?",
    consequence: "Your choices are replaced. Pins, recent folders and tabs are kept.",
    confirm: "Restore",
    apply: Settings::restore_defaults,
};

const APPEARANCE: [Switch; 9] = [
    switch("Command bar", |s| &mut s.toolbar_actions),
    switch("Hidden files button", |s| &mut s.hidden_button),
    switch("Sidebar", |s| &mut s.show_sidebar),
    switch("Details pane", |s| &mut s.show_details),
    switch("Preview in the details pane", |s| &mut s.show_preview),
    switch("Status bar", |s| &mut s.show_status_bar),
    switch("Compact rows", |s| &mut s.compact_rows),
    switch("Striped rows", |s| &mut s.striped_rows),
    switch("Coloured file icons", |s| &mut s.colored_icons),
];

const SIDEBAR: [Switch; 3] = [
    switch("Places", |s| &mut s.show_places),
    switch("Drives", |s| &mut s.show_drives),
    risky(
        "Recent folders",
        |s| &mut s.show_recent,
        false,
        Risk {
            question: "Turn off and forget the recent folders?",
            consequence: "The saved list is erased and cannot be brought back.",
            confirm: "Forget them",
            apply: |s| {
                s.show_recent = false;
                s.recent.clear();
            },
        },
    ),
];

const TABS: [Switch; 5] = [
    switch("Close buttons on every tab", |s| {
        &mut s.close_buttons_always
    }),
    switch("Full paths in tabs", |s| &mut s.full_path_tabs),
    switch("New tabs at the end", |s| &mut s.new_tab_at_end),
    switch("Remember window size", |s| &mut s.remember_window),
    risky(
        "Forget recent folders at start",
        |s| &mut s.forget_recent_at_start,
        true,
        Risk {
            question: "Forget the recent folders at every start?",
            consequence: "The saved list will be erased the next time the application opens.",
            confirm: "Forget them",
            apply: |s| s.forget_recent_at_start = true,
        },
    ),
];

const CONTENTS: [Switch; 11] = [
    switch("Hidden files", |s| &mut s.show_hidden),
    risky(
        "System files",
        |s| &mut s.show_system,
        true,
        Risk {
            question: "Show protected system files?",
            consequence: "Changing or deleting them can stop the system from working.",
            confirm: "Show them",
            apply: |s| s.show_system = true,
        },
    ),
    switch("File extensions", |s| &mut s.show_extensions),
    switch("Refresh automatically", |s| &mut s.auto_refresh),
    switch("Folder sizes", |s| &mut s.auto_folder_sizes),
    switch("Middle click for tabs", |s| &mut s.middle_click),
    switch("Select the first item", |s| &mut s.select_first),
    switch("Selection check boxes", |s| &mut s.item_checkboxes),
    switch("Play audio here", |s| &mut s.play_audio),
    switch("Open with a single click", |s| &mut s.single_click),
    switch("Adaptive context menu", |s| &mut s.adaptive_menu),
];

const COLUMNS: [Switch; 7] = [
    switch("Type column", |s| &mut s.show_type),
    switch("Created column", |s| &mut s.show_created),
    switch("Modified column", |s| &mut s.show_modified),
    switch("Size column", |s| &mut s.show_size),
    switch("Relative dates", |s| &mut s.relative_dates),
    switch("Ascending order", |s| &mut s.ascending),
    switch("Folders first", |s| &mut s.folders_first),
];

const OPERATIONS: [Switch; 6] = [
    risky(
        "Confirm before moving to trash",
        |s| &mut s.confirm_trash,
        false,
        Risk {
            question: "Move items to the trash without asking?",
            consequence: "A single press of Delete will remove the selection from its folder.",
            confirm: "Stop asking",
            apply: |s| s.confirm_trash = false,
        },
    ),
    risky(
        "Warn when an extension changes",
        |s| &mut s.warn_extension_change,
        false,
        Risk {
            question: "Change file extensions without a warning?",
            consequence: "A file with the wrong extension may not open anymore.",
            confirm: "Stop warning",
            apply: |s| s.warn_extension_change = false,
        },
    ),
    switch("Quote copied paths", |s| &mut s.quote_paths),
    switch("Search hidden files", |s| &mut s.search_hidden),
    switch("Skip .git, node_modules and target in search", |s| {
        &mut s.search_skip_common
    }),
    switch("Index folders for instant search", |s| &mut s.index_enabled),
];

/// A card with the name of a setting and its control.
fn labelled(title: &str, control: impl Into<View>) -> View {
    Border::new()
        .padding(Thickness::xy(16.0, 10.0))
        .corner_radius(CornerRadius::uniform(4.0))
        .background(Brush::from(ThemeBrush::CardBackground))
        .border_brush(Brush::from(ThemeBrush::CardStroke))
        .border_thickness(Thickness::uniform(1.0))
        .content(
            Grid::new()
                .columns([GridLength::STAR, GridLength::Pixel(220.0)])
                .children((
                    TextBlock::new()
                        .text(title)
                        .vertical_alignment(VerticalAlignment::Center),
                    Border::new()
                        .grid_column(1)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .content(control),
                )),
        )
}

fn choice<T: Copy + PartialEq + Send + 'static>(
    context: &Context,
    title: &'static str,
    options: Vec<(String, T)>,
    current: T,
    apply: fn(&mut Settings, T),
) -> Row {
    let selected = options.iter().position(|(_, value)| *value == current);
    let labels: Vec<String> = options.iter().map(|(label, _)| label.clone()).collect();
    let sender = context.sender();
    row(
        title,
        title,
        labelled(
            title,
            ComboBox::new()
                .width(220.0)
                .items_source(labels)
                .selected_index(selected)
                .on_selection_changed(move |index: Option<usize>| {
                    if let Some(&(_, value)) = index.and_then(|index| options.get(index))
                        && value != current
                    {
                        sender.send(Message::Change(Box::new(move |s| apply(s, value))));
                    }
                }),
        ),
    )
}

fn named<T: Copy>(options: &[(&str, T)]) -> Vec<(String, T)> {
    options
        .iter()
        .map(|&(label, value)| (label.to_string(), value))
        .collect()
}

/// A choice of numbers, written with their unit.
fn numbers<T: Copy + std::fmt::Display>(values: &[T], unit: &str) -> Vec<(String, T)> {
    values
        .iter()
        .map(|&value| (format!("{value}{unit}"), value))
        .collect()
}

/// One setting on the page, with the name the search looks at.
struct Row {
    title: String,
    view: KeyedView,
}

fn row(title: &str, key: impl Into<String>, view: impl Into<View>) -> Row {
    Row {
        title: title.to_string(),
        view: KeyedView::new(key.into(), view.into()),
    }
}

/// The groups of settings, in the order of the list at the left.
const SECTIONS: [&str; 7] = [
    "Appearance",
    "Sidebar and details",
    "Startup, tabs and window",
    "File list",
    "Columns and sorting",
    "Operations and search",
    "Keyboard shortcuts",
];

/// Whether a setting answers a search: every word is in its name or its group.
fn matches(title: &str, section: &str, query: &str) -> bool {
    let text = format!("{title} {section}").to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

fn heading(title: &str) -> KeyedView {
    KeyedView::new(
        format!("heading {title}"),
        TextBlock::new()
            .text(title)
            .font_size(16.0)
            .font_weight(FontWeight::SEMI_BOLD)
            .margin(Thickness::new(0.0, 12.0, 0.0, 4.0)),
    )
}

/// Keys of the file list that run no command of their own.
const LIST_KEYS: [(&str, &str); 6] = [
    ("Move the selection", "Up, Down, Home, End"),
    ("Extend the selection", "Shift with a movement key"),
    ("Toggle one item", "Ctrl+click"),
    ("Add a range", "Ctrl+Shift+click"),
    ("Clear, cancel or close", "Escape"),
    ("Up one level or back", "Backspace"),
];

/// Every shortcut, as the name of an action and its keys. A custom shortcut is
/// shown in place of the default one.
fn shortcuts(custom: &BTreeMap<String, String>) -> Vec<(&'static str, String)> {
    let commands = std::iter::once(Command::Palette)
        .chain(PALETTE)
        .filter(|command| !command.keys().is_empty())
        .map(|command| {
            let keys = match custom.get(&format!("{command:?}")) {
                Some(keys) => keys.clone(),
                None => command.keys().to_string(),
            };
            (command.label(), keys)
        });
    let listed = LIST_KEYS
        .into_iter()
        .map(|(action, keys)| (action, keys.to_string()));
    listed.chain(commands).collect()
}

impl FileManager {
    fn switches(&self, context: &Context, switches: &'static [Switch]) -> Vec<Row> {
        let mut current = self.store.get().clone();
        switches
            .iter()
            .map(|switch| {
                let on = *(switch.field)(&mut current);
                let sender = context.sender();
                let field = switch.field;
                let risk = switch.risk;
                let toggle = ToggleSwitch::new()
                    .is_on(on)
                    .on_toggled(move |value: bool| {
                        if value == on {
                            return;
                        }
                        let _ = match risk {
                            Some((risky, risk)) if value == risky => {
                                sender.send(Message::Ask(risk))
                            }
                            _ => sender.send(Message::Change(Box::new(move |s| {
                                *field(s) = value;
                            }))),
                        };
                    });
                // A new key after a question rebuilds the switch, so that a
                // refused change shows the old position again.
                let answered = if risk.is_some() { self.answered } else { 0 };
                row(
                    switch.title,
                    format!("{} {answered}", switch.title),
                    labelled(switch.title, toggle),
                )
            })
            .collect()
    }

    pub(super) fn settings_page(&self, context: &Context) -> View {
        let settings = self.store.get();
        let mut groups: Vec<Vec<Row>> = Vec::new();
        let mut items = vec![
            choice(
                context,
                "Theme",
                named(&[
                    ("System", ThemeChoice::System),
                    ("Light", ThemeChoice::Light),
                    ("Dark", ThemeChoice::Dark),
                ]),
                settings.theme,
                |s, v| s.theme = v,
            ),
            choice(
                context,
                "Default view",
                named(&[
                    ("Details", ViewMode::Details),
                    ("List", ViewMode::List),
                    ("Grid", ViewMode::Grid),
                    ("Miller", ViewMode::Miller),
                ]),
                settings.view_mode,
                |s, v| s.view_mode = v,
            ),
            choice(
                context,
                "Accent colour",
                named(&[
                    ("Blue", Accent::Blue),
                    ("Purple", Accent::Purple),
                    ("Green", Accent::Green),
                    ("Orange", Accent::Orange),
                    ("Pink", Accent::Pink),
                ]),
                settings.accent,
                |s, v| s.accent = v,
            ),
            choice(
                context,
                "Preview length",
                numbers(&[50, 200, 500, 1000], " lines"),
                settings.preview_lines,
                |s, v| s.preview_lines = v,
            ),
        ];
        items.extend(self.switches(context, &APPEARANCE));

        groups.push(std::mem::take(&mut items));
        items.extend(self.switches(context, &SIDEBAR));
        items.push(choice(
            context,
            "Sidebar width",
            numbers(&[160, 180, 220, 260, 320], " px"),
            settings.sidebar_width,
            |s, v| s.sidebar_width = v,
        ));
        items.push(choice(
            context,
            "Details width",
            numbers(&[240, 300, 360, 440], " px"),
            settings.details_width,
            |s, v| s.details_width = v,
        ));
        items.push(choice(
            context,
            "Recent folders kept",
            numbers(&[3, 5, 8, 12, 20], ""),
            settings.recent_limit,
            |s, v| s.recent_limit = v,
        ));

        groups.push(std::mem::take(&mut items));
        items.push(choice(
            context,
            "Open at startup",
            named(&[
                ("Home page", StartFolder::Home),
                ("Last folder", StartFolder::LastVisited),
                ("Previous tabs", StartFolder::PreviousTabs),
                ("Chosen folder", StartFolder::Custom),
            ]),
            settings.start_folder,
            |s, v| s.start_folder = v,
        ));
        let sender = context.sender();
        let chosen = settings.custom_folder.clone();
        items.push(row(
            "Chosen folder",
            "chosen folder",
            labelled(
                "Chosen folder",
                TextBox::new()
                    .width(220.0)
                    .text(chosen.clone())
                    .placeholder_text("Full path")
                    .on_text_changed(move |text: String| {
                        if text != chosen {
                            sender.send(Message::Change(Box::new(move |s| {
                                s.custom_folder = text;
                            })));
                        }
                    }),
            ),
        ));
        items.push(choice(
            context,
            "New tab opens",
            named(&[
                ("Current folder", NewTabFolder::Current),
                ("Home page", NewTabFolder::Home),
            ]),
            settings.new_tab_folder,
            |s, v| s.new_tab_folder = v,
        ));
        items.extend(self.switches(context, &TABS));

        groups.push(std::mem::take(&mut items));
        items.extend(self.switches(context, &CONTENTS));
        items.push(choice(
            context,
            "Filter matches",
            named(&[
                ("Anywhere in the name", FilterMatch::Anywhere),
                ("Start of the name", FilterMatch::Start),
            ]),
            settings.filter_match,
            |s, v| s.filter_match = v,
        ));
        items.push(choice(
            context,
            "Backspace key",
            named(&[
                ("Up one level", BackspaceKey::Up),
                ("Back", BackspaceKey::Back),
            ]),
            settings.backspace,
            |s, v| s.backspace = v,
        ));
        items.push(choice(
            context,
            "Address suggestions",
            numbers(&[0, 4, 8, 16], ""),
            settings.address_suggestions,
            |s, v| s.address_suggestions = v,
        ));

        groups.push(std::mem::take(&mut items));
        items.extend(self.switches(context, &COLUMNS));
        items.push(choice(
            context,
            "Size units",
            named(&[
                ("1024 (KB)", SizeUnits::Binary),
                ("1000 (kB)", SizeUnits::Decimal),
                ("Bytes", SizeUnits::Bytes),
            ]),
            settings.size_units,
            |s, v| s.size_units = v,
        ));
        items.push(choice(
            context,
            "Date format",
            named(&[
                ("Year first", DateStyle::Iso),
                ("Day first", DateStyle::DayFirst),
                ("Month first", DateStyle::MonthFirst),
            ]),
            settings.date_style,
            |s, v| s.date_style = v,
        ));
        items.push(choice(
            context,
            "Name order",
            named(&[
                ("Natural (2 before 10)", NameOrder::Natural),
                ("Ignore case", NameOrder::IgnoreCase),
                ("Case sensitive", NameOrder::CaseSensitive),
            ]),
            settings.name_order,
            |s, v| s.name_order = v,
        ));

        groups.push(std::mem::take(&mut items));
        items.extend(self.switches(context, &OPERATIONS));
        items.push(choice(
            context,
            "When a name is taken",
            named(&[
                ("Ask", ConflictChoice::Ask),
                ("Keep both", ConflictChoice::KeepBoth),
                ("Skip", ConflictChoice::Skip),
            ]),
            settings.conflict_choice,
            |s, v| s.conflict_choice = v,
        ));
        items.push(choice(
            context,
            "Terminal",
            named(&[
                ("Automatic", TerminalChoice::Automatic),
                ("PowerShell", TerminalChoice::PowerShell),
                ("Command Prompt", TerminalChoice::CommandPrompt),
            ]),
            settings.terminal,
            |s, v| s.terminal = v,
        ));
        items.push(choice(
            context,
            "Maximum search results",
            numbers(&[500, 1000, 5000, 20000], ""),
            settings.search_limit,
            |s, v| s.search_limit = v,
        ));
        items.push(choice(
            context,
            "Text search file size",
            numbers(&[1, 10, 50, 200], " MB"),
            settings.content_limit_mb,
            |s, v| s.content_limit_mb = v,
        ));
        for root in &settings.indexed_roots {
            let title = root.display().to_string();
            let path = root.clone();
            items.push(row(
                &title,
                format!("indexed {title}"),
                labelled(
                    &title,
                    button(context, "Remove", true, move || {
                        Message::IndexRemove(path.clone())
                    }),
                ),
            ));
        }
        items.push(row(
            "Search index",
            "search index",
            labelled(
                &self.index_status_text(),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        button(context, "Index current folder", true, || {
                            Message::IndexAddCurrent
                        }),
                        button(context, "Rebuild index", true, || Message::IndexRebuild),
                    )),
            ),
        ));

        groups.push(std::mem::take(&mut items));
        groups.push(
            shortcuts(&settings.custom_shortcuts)
                .into_iter()
                .map(|(action, keys)| {
                    row(
                        action,
                        format!("shortcut {action}"),
                        labelled(action, TextBlock::new().text(keys.as_str())),
                    )
                })
                .collect(),
        );
        self.settings_layout(context, groups)
    }

    /// The groups at the left; at the right the chosen one, or what the search finds.
    fn settings_layout(&self, context: &Context, groups: Vec<Vec<Row>>) -> View {
        let palette = self.palette();
        let query = self.settings_query.trim();
        let chosen = self.settings_section.min(SECTIONS.len() - 1);

        let mut list: Vec<KeyedView> = Vec::new();
        for (index, name) in SECTIONS.into_iter().enumerate() {
            let background = if query.is_empty() && index == chosen {
                palette.bar
            } else {
                Color::transparent()
            };
            let select = ghost(&palette)
                .height(36.0)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Left)
                .on_click(context.callback(move |()| Message::SettingsSection(index)))
                .content(TextBlock::new().text(name));
            list.push(KeyedView::new(
                name,
                Border::new()
                    .corner_radius(CornerRadius::uniform(6.0))
                    .background(brush(background))
                    .content(select),
            ));
        }
        let menu = StackPanel::new()
            .spacing(2.0)
            .margin(Thickness::new(12.0, 0.0, 4.0, 12.0))
            .children((
                StackPanel::new().spacing(2.0).keyed_children(list),
                Border::new()
                    .margin(Thickness::new(0.0, 16.0, 0.0, 0.0))
                    .content(button(context, "Restore default settings", true, || {
                        Message::Ask(RESTORE)
                    })),
            ));

        let mut found: Vec<KeyedView> = Vec::new();
        for (index, (name, rows)) in SECTIONS.into_iter().zip(groups).enumerate() {
            if query.is_empty() && index != chosen {
                continue;
            }
            let mut rows = rows
                .into_iter()
                .filter(|row| matches(&row.title, name, query))
                .peekable();
            if rows.peek().is_some() {
                found.push(heading(name));
                found.extend(rows.map(|row| row.view));
            }
        }
        if found.is_empty() {
            found.push(KeyedView::new(
                "nothing",
                TextBlock::new()
                    .margin(Thickness::new(0.0, 16.0, 0.0, 0.0))
                    .text("No setting matches the search."),
            ));
        }

        let header = Grid::new()
            .grid_column_span(2)
            .columns([GridLength::STAR, GridLength::Pixel(280.0)])
            .margin(Thickness::new(24.0, 16.0, 24.0, 12.0))
            .children((
                TextBlock::new()
                    .font_size(28.0)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .text("Settings"),
                TextBox::new()
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .text(self.settings_query.clone())
                    .placeholder_text("Search settings")
                    .on_text_changed(context.callback(Message::SettingsQuery)),
            ));
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .columns([GridLength::Pixel(240.0), GridLength::STAR])
            .children((
                header,
                Border::new().grid_row(1).content(menu),
                ScrollViewer::new().grid_row(1).grid_column(1).content(
                    StackPanel::new()
                        .spacing(4.0)
                        .margin(Thickness::new(16.0, 0.0, 24.0, 32.0))
                        .keyed_children(found),
                ),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_looks_at_names_and_groups() {
        assert!(matches("Theme", "Appearance", ""));
        assert!(matches("Hidden files", "File list", "hidden FILE"));
        assert!(matches("Theme", "Appearance", "appear"));
        assert!(!matches("Theme", "Appearance", "theme drive"));
    }

    #[test]
    fn shortcuts_are_listed_once() {
        let list = shortcuts(&BTreeMap::new());
        let names: std::collections::HashSet<_> = list.iter().map(|(name, _)| name).collect();
        assert_eq!(names.len(), list.len());
        assert!(list.iter().all(|(_, keys)| !keys.is_empty()));
    }

    #[test]
    fn custom_shortcut_replaces_the_shown_keys() {
        let custom = BTreeMap::from([("Copy".to_string(), "Ctrl+Shift+K".to_string())]);
        let list = shortcuts(&custom);
        let copy = list.iter().find(|(name, _)| *name == "Copy").unwrap();
        assert_eq!(copy.1, "Ctrl+Shift+K");
        let paste = list.iter().find(|(name, _)| *name == "Paste").unwrap();
        assert_eq!(paste.1, "Ctrl+V");
    }
}
