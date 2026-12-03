//! The window frame: title bar with tabs, navigation, commands and messages.

use std::path::PathBuf;

use windows_reactor::*;

use super::commands::Command;
use super::features;
use super::tabs::folder_label;
use super::theme::{Palette, brush};
use super::{Confirm, FileManager, Message, Naming, icons};
use crate::fs::{self, SortKey};
use crate::ops::Decision;
use crate::settings::{ThemeChoice, ViewMode};

pub(super) const WINDOW_SIZE: (f64, f64) = (1100.0, 700.0);

/// The width of the window buttons and the space around the title bar content.
/// The width of the sidebar while it only holds its buttons.
const RAIL_WIDTH: f64 = 56.0;
/// What the title bar keeps for itself: its padding, the drag region it
/// reserves, and the min, max and close buttons. Wider content gets clipped.
const TITLE_BAR_RESERVED: f64 = 280.0;
/// The room for the new tab button and the spacing around it.
const NEW_TAB_ROOM: f64 = 48.0;
const TAB_SPACING: f64 = 4.0;
const MAX_TAB_WIDTH: f64 = 220.0;
/// The narrowest a tab gets; more tabs than fit go in a menu.
const MIN_TAB_WIDTH: f64 = 48.0;
/// Fits an icon between the paddings of a button.
const ICON_BUTTON: f64 = 40.0;
/// Long paths drop their middle, so that the current folder stays visible.
const SHOWN_CRUMBS: usize = 3;
const CRUMB_CHARS: usize = 16;

const SORTS: [(SortKey, &str); 5] = [
    (SortKey::Name, "Name"),
    (SortKey::Modified, "Date modified"),
    (SortKey::Created, "Date created"),
    (SortKey::Size, "Size"),
    (SortKey::Type, "Type"),
];

pub(super) type Context<'a> = ViewContext<FileManager>;

pub(super) fn button(
    context: &Context,
    label: &str,
    enabled: bool,
    message: impl Fn() -> Message + 'static,
) -> View {
    Button::new()
        .is_enabled(enabled)
        .on_click(context.callback(move |()| message()))
        .content(label)
}

/// A borderless button.
pub(super) fn ghost(palette: &Palette) -> Button {
    Button::new()
        .style(ButtonStyle::Subtle)
        .min_width(0.0)
        .resource_overrides(
            ResourceOverrides::new()
                .set("SubtleButtonBackgroundPointerOver", palette.hover)
                .set("SubtleButtonBackgroundPressed", palette.active),
        )
}

/// A surface behind a button that stands out while it is chosen. The resources of
/// a button do not follow later changes, so the button cannot colour itself.
pub(super) fn chosen(active: bool, color: Color, button: impl Into<View>) -> View {
    Border::new()
        .corner_radius(CornerRadius::uniform(4.0))
        .background(brush(if active { color } else { Color::transparent() }))
        .content(button)
}

/// An icon, dimmed while its button cannot be pressed.
fn dimmed(icon: icons::Icon, palette: &Palette, enabled: bool) -> View {
    Border::new()
        .opacity(if enabled { 1.0 } else { 0.4 })
        .content(icons::show(icon, palette.foreground, 16.0))
}

/// A square toolbar button: an icon, with its name in a tooltip.
pub(super) fn tool(
    context: &Context,
    palette: &Palette,
    icon: icons::Icon,
    name: &str,
    enabled: bool,
    message: impl Fn() -> Message + 'static,
) -> View {
    ghost(palette)
        .width(ICON_BUTTON)
        .height(30.0)
        .is_enabled(enabled)
        .on_click(context.callback(move |()| message()))
        .automation_name(name)
        .content(dimmed(icon, palette, enabled))
        .tooltip(name)
}

fn row(spacing: f64, children: impl IntoViews) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(spacing)
        .children(children)
}

fn label(text: impl Into<String>) -> View {
    TextBlock::new()
        .vertical_alignment(VerticalAlignment::Center)
        .text(text.into())
        .into()
}

/// Places any view in a row of a grid.
pub(super) fn at(row: i32, child: impl Into<View>) -> View {
    Border::new().grid_row(row).content(child)
}

/// Places any view in a column of a grid.
fn beside(column: i32, child: impl Into<View>) -> View {
    Border::new()
        .grid_column(column)
        .vertical_alignment(VerticalAlignment::Center)
        .content(child)
}

/// Places a view that fills a column of a grid.
fn column(column: i32, child: impl Into<View>) -> View {
    Border::new().grid_column(column).content(child)
}

/// A thin vertical line between groups of buttons.
fn divider(palette: &Palette) -> View {
    Border::new()
        .width(1.0)
        .height(18.0)
        .margin(Thickness::xy(4.0, 0.0))
        .vertical_alignment(VerticalAlignment::Center)
        .background(brush(palette.border))
        .into()
}

/// A strip across the window with a line below it.
fn strip(palette: &Palette, height: f64, child: impl Into<View>) -> View {
    Border::new()
        .height(height)
        .padding(Thickness::xy(8.0, 0.0))
        .background(brush(palette.bar))
        .border_brush(brush(palette.border))
        .border_thickness(Thickness::new(0.0, 0.0, 0.0, 1.0))
        .content(child)
}

impl FileManager {
    pub(super) fn palette(&self) -> Palette {
        let settings = self.store.get();
        let dark = match settings.theme {
            ThemeChoice::System => self.system_dark,
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
        };
        Palette::new(dark, settings.accent)
    }

    pub(super) fn render(&self, context: &mut Context) -> View {
        let settings = self.store.get();
        let palette = self.palette();
        context.window_title("File Manager");
        context.window_visuals(
            WindowVisuals::new()
                .theme(match settings.theme {
                    ThemeChoice::System => WindowTheme::System,
                    ThemeChoice::Light => WindowTheme::Light,
                    ThemeChoice::Dark => WindowTheme::Dark,
                })
                .client_size(self.start_size.0, self.start_size.1),
        );
        context.on_window_size(context.callback(Message::Resized));
        context.on_color_scheme(context.callback(Message::ColorScheme));
        let body = if self.settings_open {
            Grid::new()
                .grid_row(1)
                .columns([GridLength::Pixel(RAIL_WIDTH), GridLength::STAR])
                .children((
                    column(0, self.rail(context)),
                    column(1, self.settings_page(context)),
                ))
        } else {
            self.files_page(context)
        };
        let status = if settings.show_status_bar && !self.settings_open {
            self.status(&palette)
        } else {
            View::empty()
        };
        let window = Grid::new()
            .rows([
                GridLength::Auto,
                GridLength::STAR,
                GridLength::Auto,
                GridLength::Auto,
            ])
            .children((
                self.title_bar(context, &palette),
                body,
                at(2, self.player(context)),
                at(3, status),
                self.dialog(context),
            ));
        // The menus float over everything.
        Grid::new().background(brush(palette.background)).children((
            // Invisible; it takes the keyboard while no row or field does.
            Button::new()
                .element_ref(&self.window_focus)
                .opacity(0.0)
                .width(1.0)
                .height(1.0)
                .min_width(0.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Bottom),
            window,
            self.overlays(context),
        ))
    }

    /// The sidebar beside the bars, the list or start page, and the details.
    fn files_page(&self, context: &Context) -> View {
        let settings = self.store.get();
        let palette = self.palette();
        let home = fs::is_home_page(&self.current);
        let sidebar = if settings.show_sidebar {
            f64::from(settings.sidebar_width.clamp(140, 400))
        } else {
            RAIL_WIDTH
        };
        let details = (settings.show_details && !home)
            .then(|| f64::from(settings.details_width.clamp(200, 600)));
        let width = (self.width - sidebar - details.unwrap_or(0.0)).max(360.0);

        let mode = self.folder_mode();
        let content = if home {
            self.home(context, width)
        } else if mode == ViewMode::Details {
            self.list(context, width)
        } else if mode == ViewMode::Miller {
            let folders = self.selection_folders();
            self.miller(context, &self.children, &folders)
        } else {
            self.tiles(context, width, mode, &self.thumbs)
        };
        let mut panes = vec![KeyedView::new(
            "content",
            Border::new().grid_column(0).content(content),
        )];
        if details.is_some() {
            panes.push(KeyedView::new(
                "details",
                Border::new()
                    .grid_column(1)
                    .border_brush(brush(palette.border))
                    .border_thickness(Thickness::new(1.0, 0.0, 0.0, 0.0))
                    .content(self.details(context)),
            ));
        }
        let commands = if !home && settings.toolbar_actions {
            at(1, self.commands(context, &palette))
        } else {
            at(1, View::empty())
        };
        let side = if settings.show_sidebar {
            self.sidebar(context)
        } else {
            self.rail(context)
        };
        let main = Grid::new()
            .grid_column(1)
            .rows([
                GridLength::Auto,
                GridLength::Auto,
                GridLength::Auto,
                GridLength::STAR,
            ])
            .children((
                at(0, self.navigation(context, &palette)),
                commands,
                at(
                    2,
                    StackPanel::new().children((
                        self.suggestion_bar(context),
                        self.batch_bar(context),
                        self.bars(context),
                    )),
                ),
                Grid::new()
                    .grid_row(3)
                    .columns([
                        GridLength::STAR,
                        details.map_or(GridLength::Auto, GridLength::Pixel),
                    ])
                    .keyed_children(panes),
            ));
        Grid::new()
            .grid_row(1)
            .columns([GridLength::Pixel(sidebar), GridLength::STAR])
            .children((Border::new().grid_column(0).content(side), main))
    }

    /// The title bar holds the tabs alone.
    fn title_bar(&self, context: &Context, palette: &Palette) -> View {
        let content = Border::new()
            .height(42.0)
            // The title bar centres its content unless that fills it.
            .width(title_content_width(self.width))
            .content(self.tab_strip(context, palette));
        Border::new()
            .grid_row(0)
            .background(brush(palette.title_bar))
            .content(
                TitleBar::new()
                    .preferred_height(WindowTitleBarHeight::Tall)
                    .slot(TitleBarSlot::Content, content),
            )
    }

    fn tab_strip(&self, context: &Context, palette: &Palette) -> View {
        let settings = self.store.get();
        let mut tabs: Vec<KeyedView> = Vec::new();
        let shown = shown_tabs(self.width, self.tabs.len(), self.active_tab);
        let overflow = shown.len() < self.tabs.len();
        let tab_width = tab_width(self.width, shown.len(), overflow);
        for index in shown {
            let tab = &self.tabs[index];
            let active = index == self.active_tab;
            let path = if active { &self.current } else { &tab.current };
            let home = fs::is_home_page(path);
            let text = if settings.full_path_tabs && !home {
                path.display().to_string()
            } else {
                folder_label(path)
            };
            let icon = if home { icons::HOUSE } else { icons::FOLDER };
            let color = if active {
                palette.foreground
            } else {
                palette.muted
            };
            let select = ghost(palette)
                .height(30.0)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Left)
                .on_click(context.callback(move |()| Message::SwitchTab(index)))
                .content(
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::STAR])
                        .column_spacing(8.0)
                        .children((
                            icons::show(icon, palette.accent, 16.0),
                            TextBlock::new()
                                .grid_column(1)
                                .vertical_alignment(VerticalAlignment::Center)
                                .foreground(brush(color))
                                .max_lines(1)
                                .text_trimming(TextTrimming::CharacterEllipsis)
                                .text(text),
                        )),
                );
            // The last tab cannot be closed; others close from the active tab.
            let closable = self.tabs.len() > 1 && (active || settings.close_buttons_always);
            let close = if closable {
                tool(context, palette, icons::X, "Close tab", true, move || {
                    Message::CloseTab(index)
                })
            } else {
                View::empty()
            };
            let background = if active {
                palette.bar
            } else {
                Color::transparent()
            };
            let folder = path.clone();
            let surface = Border::new()
                .width(tab_width)
                .height(34.0)
                .padding(Thickness::xy(4.0, 0.0))
                .corner_radius(CornerRadius::new(8.0, 8.0, 0.0, 0.0))
                .background(brush(background))
                .content(
                    Grid::new()
                        .columns([GridLength::STAR, GridLength::Auto])
                        .children((beside(0, select), beside(1, close))),
                );
            let sender = context.sender();
            let middle = settings.middle_click;
            let tab = self
                .droppable(context, folder)
                // A middle click closes the tab.
                .on_pointer_pressed(move |pointer: PointerEventInfo| {
                    if middle && pointer.is_middle_button_pressed {
                        sender.send(Message::CloseTab(index));
                    }
                })
                .content(surface);
            tabs.push(KeyedView::new(index, tab));
        }
        // With more tabs than fit, a menu lists them all.
        let all_tabs = if overflow {
            let items: Vec<MenuItem> = self
                .tabs
                .iter()
                .enumerate()
                .map(|(index, tab)| {
                    let path = if index == self.active_tab {
                        &self.current
                    } else {
                        &tab.current
                    };
                    let name = folder_label(path);
                    MenuItem::item(index.to_string(), format!("{}. {name}", index + 1))
                })
                .collect();
            let sender = context.sender();
            ghost(palette)
                .height(30.0)
                .content(icons::show(icons::CHEVRON_DOWN, palette.muted, 16.0))
                .menu(Menu::new(items, move |clicked: String| {
                    if let Ok(index) = clicked.parse() {
                        sender.send(Message::SwitchTab(index));
                    }
                }))
        } else {
            View::empty()
        };
        // Sized to the tabs, not the whole bar: the empty space beside them stays
        // free for dragging the window.
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(TAB_SPACING)
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Bottom)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(TAB_SPACING)
                    .keyed_children(tabs),
                all_tabs,
                tool(context, palette, icons::PLUS, "New tab", true, || {
                    Message::NewTab
                }),
            ))
    }

    /// The breadcrumbs, or a text field to type a path.
    fn path_bar(&self, context: &Context, palette: &Palette) -> View {
        if self.path_editing {
            return Grid::new()
                .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                .column_spacing(2.0)
                .children((
                    TextBox::new()
                        .element_ref(&self.path_field)
                        .grid_column(0)
                        .text(self.address.clone())
                        .placeholder_text("Path")
                        .on_text_changed(context.callback(Message::AddressChanged)),
                    beside(
                        1,
                        tool(
                            context,
                            palette,
                            icons::CHECK,
                            "Go to this path",
                            true,
                            || Message::SubmitAddress,
                        ),
                    ),
                    beside(
                        2,
                        tool(context, palette, icons::X, "Stop editing", true, || {
                            Message::EditPath(false)
                        }),
                    ),
                ));
        }
        let home = fs::is_home_page(&self.current);
        let crumb = |content: View, path: PathBuf| -> View {
            let folder = path.clone();
            let button = ghost(palette)
                .height(30.0)
                .on_click(context.callback(move |()| Message::Go(path.clone())))
                .content(content);
            self.droppable(context, folder).content(button)
        };
        // The start page leads every path.
        let house = icons::show(icons::HOUSE, palette.foreground, 16.0);
        let first = if home {
            row(8.0, (house, label("Home")))
        } else {
            house
        };
        let mut crumbs = vec![KeyedView::new("home", crumb(first, PathBuf::new()))];
        if !home {
            let mut path_crumbs = fs::breadcrumbs(&self.current);
            // The first of the kept folders leads back to the hidden ones.
            if path_crumbs.len() > SHOWN_CRUMBS {
                path_crumbs.drain(1..path_crumbs.len() - (SHOWN_CRUMBS - 1));
                path_crumbs[1].0.insert_str(0, "… ");
            }
            let last = path_crumbs.len().saturating_sub(1);
            for (index, (name, path)) in path_crumbs.into_iter().enumerate() {
                crumbs.push(KeyedView::new(
                    format!("chevron {index}"),
                    icons::show(icons::CHEVRON_RIGHT, palette.muted, 12.0),
                ));
                // Long names above the shown folder are cut.
                let name = if index < last && name.chars().count() > CRUMB_CHARS {
                    let start: String = name.chars().take(CRUMB_CHARS - 1).collect();
                    format!("{start}…")
                } else {
                    name
                };
                // The folders above the shown one are dimmed.
                let color = if index < last {
                    palette.muted
                } else {
                    palette.foreground
                };
                // The padding of the button leaves a pixel too little for a line.
                let text = TextBlock::new()
                    .margin(Thickness::xy(0.0, -2.0))
                    .foreground(brush(color))
                    .text(name);
                crumbs.push(KeyedView::new(
                    format!("crumb {index}"),
                    crumb(text.into(), path),
                ));
            }
        }
        let sender = context.sender();
        Border::new()
            .height(32.0)
            .padding(Thickness::xy(4.0, 0.0))
            .corner_radius(CornerRadius::uniform(4.0))
            .background(brush(palette.background))
            .border_brush(brush(palette.input))
            .border_thickness(Thickness::uniform(1.0))
            .content(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .children((
                        beside(
                            0,
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(2.0)
                                .keyed_children(crumbs),
                        ),
                        // The empty space starts typing.
                        Border::new()
                            .grid_column(1)
                            .min_width(40.0)
                            .background(brush(Color::transparent()))
                            .on_pointer_pressed(move |_: PointerEventInfo| {
                                sender.send(Message::EditPath(true));
                            }),
                    )),
            )
    }

    fn navigation(&self, context: &Context, palette: &Palette) -> View {
        let folder = !fs::is_home_page(&self.current);
        let search = if folder && !self.filter.trim().is_empty() {
            tool(
                context,
                palette,
                icons::SEARCH,
                "Search subfolders",
                true,
                || Message::Search,
            )
        } else {
            View::empty()
        };
        let buttons = row(
            0.0,
            (
                tool(
                    context,
                    palette,
                    icons::ARROW_LEFT,
                    "Back",
                    !self.back.is_empty(),
                    || Message::Back,
                ),
                tool(
                    context,
                    palette,
                    icons::ARROW_RIGHT,
                    "Forward",
                    !self.forward.is_empty(),
                    || Message::Forward,
                ),
                tool(context, palette, icons::ARROW_UP, "Up", folder, || {
                    Message::Up
                }),
                tool(context, palette, icons::REFRESH, "Refresh", true, || {
                    Message::Refresh
                }),
                divider(palette),
            ),
        );
        strip(
            palette,
            48.0,
            Grid::new()
                .columns([
                    GridLength::Auto,
                    GridLength::STAR,
                    GridLength::Pixel(240.0),
                    GridLength::Auto,
                ])
                .column_spacing(4.0)
                .children((
                    beside(0, buttons),
                    beside(1, self.path_bar(context, palette)),
                    beside(
                        2,
                        TextBox::new()
                            .element_ref(&self.search_field)
                            .text(self.filter.clone())
                            .placeholder_text("Search")
                            .on_text_changed(context.callback(Message::FilterChanged)),
                    ),
                    beside(3, search),
                )),
        )
    }

    fn commands(&self, context: &Context, palette: &Palette) -> View {
        let settings = self.store.get();
        let count = self.selection.len();
        let some = count > 0;
        let show_details = !settings.show_details;
        let show_hidden = !settings.show_hidden;
        let drop_down = |icon, text: &str| {
            row(
                6.0,
                (
                    icons::show(icon, palette.foreground, 16.0),
                    label(text),
                    icons::show(icons::CHEVRON_DOWN, palette.foreground, 12.0),
                ),
            )
        };

        let sender = context.sender();
        let new = ghost(palette)
            .height(30.0)
            .content(drop_down(icons::PLUS, "New"))
            .menu(Menu::new(
                [
                    MenuItem::item("folder", "Folder"),
                    MenuItem::item("file", "File"),
                ],
                move |label: String| {
                    sender.send(match label.as_str() {
                        "Folder" => Message::NewFolder,
                        _ => Message::NewFile,
                    });
                },
            ));

        let mark =
            |chosen: bool, text: &str| format!("{}{text}", if chosen { "✓  " } else { "     " });
        let mut sorts: Vec<MenuItem> = SORTS
            .iter()
            .map(|&(key, name)| MenuItem::item(name, mark(key == settings.sort_key, name)))
            .collect();
        sorts.push(MenuItem::separator("direction"));
        for (up, name) in [(true, "Ascending"), (false, "Descending")] {
            sorts.push(MenuItem::item(name, mark(up == settings.ascending, name)));
        }
        let sender = context.sender();
        let sort = ghost(palette)
            .height(30.0)
            .content(drop_down(icons::ARROW_UP_DOWN, "Sort"))
            .menu(Menu::new(sorts, move |clicked: String| {
                let key = SORTS.iter().find(|(_, name)| clicked.ends_with(name));
                if let Some(&(key, _)) = key {
                    sender.send(Message::Change(Box::new(move |s| s.sort_key = key)));
                } else {
                    let up = clicked.ends_with("Ascending");
                    sender.send(Message::Change(Box::new(move |s| s.ascending = up)));
                }
            }));

        let sender = context.sender();
        let view = ghost(palette)
            .height(30.0)
            .content(drop_down(icons::PANEL_RIGHT, "View"))
            .menu(Menu::new(
                [
                    MenuItem::item("Details", "Details"),
                    MenuItem::item("List", "List"),
                    MenuItem::item("Grid", "Grid"),
                    MenuItem::item("Miller", "Miller columns"),
                    MenuItem::separator("scope"),
                    MenuItem::item("Reset", "Reset folder"),
                ],
                move |clicked: String| {
                    let mode = match clicked.as_str() {
                        "List" => Some(ViewMode::List),
                        "Grid" => Some(ViewMode::Grid),
                        "Miller" => Some(ViewMode::Miller),
                        "Details" => Some(ViewMode::Details),
                        _ => None,
                    };
                    sender.send(Message::SetFolderView(mode));
                },
            ));

        let sender = context.sender();
        let more = ghost(palette)
            .width(ICON_BUTTON)
            .height(30.0)
            .automation_name("More")
            .content(icons::show(icons::ELLIPSIS, palette.foreground, 16.0))
            .menu(Menu::new(
                [
                    MenuItem::item("all", "Select all"),
                    MenuItem::item("none", "Clear selection"),
                    MenuItem::separator("first"),
                    MenuItem::item("zip", "Compress to zip"),
                    MenuItem::item("extract", "Extract archive"),
                    MenuItem::separator("second"),
                    MenuItem::item("pin", "Pin or unpin folder"),
                    MenuItem::item("terminal", "Open terminal here"),
                    MenuItem::separator("third"),
                    MenuItem::item("delete", "Delete permanently"),
                    MenuItem::separator("fourth"),
                    MenuItem::item("palette", "Command palette"),
                ],
                move |label: String| {
                    let message = match label.as_str() {
                        "Select all" => Message::SelectAll,
                        "Clear selection" => Message::ClearSelection,
                        "Compress to zip" => Message::Compress,
                        "Extract archive" => Message::Extract,
                        "Pin or unpin folder" => Message::TogglePin,
                        "Open terminal here" => Message::OpenTerminal,
                        "Delete permanently" => Message::AskDelete,
                        "Command palette" => Message::Run(Command::Palette),
                        _ => return,
                    };
                    sender.send(message);
                },
            ));

        let hidden = if settings.hidden_button {
            let button = ghost(palette)
                .width(ICON_BUTTON)
                .height(30.0)
                .automation_name("Show hidden files")
                .on_click(context.callback(move |()| {
                    Message::Change(Box::new(move |s| s.show_hidden = show_hidden))
                }))
                .content(icons::show(icons::EYE, palette.foreground, 16.0))
                .tooltip("Show hidden files");
            chosen(settings.show_hidden, palette.active, button)
        } else {
            View::empty()
        };
        let details = ghost(palette)
            .height(30.0)
            .automation_name("Details pane")
            .on_click(context.callback(move |()| {
                Message::Change(Box::new(move |s| s.show_details = show_details))
            }))
            .content(row(
                6.0,
                (
                    icons::show(icons::PANEL_RIGHT, palette.foreground, 16.0),
                    label("Details"),
                ),
            ));
        let details = chosen(settings.show_details, palette.active, details);

        let command = |icon, name, enabled, message: fn() -> Message| {
            tool(context, palette, icon, name, enabled, message)
        };
        let start = row(
            0.0,
            (
                new,
                divider(palette),
                command(icons::SCISSORS, "Cut", some, || Message::Copy { cut: true }),
                command(icons::COPY, "Copy", some, || Message::Copy { cut: false }),
                command(icons::CLIPBOARD_PASTE, "Paste", true, || Message::Paste),
                command(icons::PENCIL, "Rename", count == 1, || Message::Rename),
                command(icons::TRASH, "Move to trash", some, || Message::Trash),
                divider(palette),
                command(icons::UNDO, "Undo", self.can_undo, || Message::Undo),
                command(icons::REDO, "Redo", self.can_redo, || Message::Redo),
                divider(palette),
                sort,
                view,
                more,
            ),
        );
        strip(
            palette,
            42.0,
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    beside(
                        0,
                        ScrollViewer::new()
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Hidden)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .content(start),
                    ),
                    // The view toggles sit at the far end.
                    beside(1, row(4.0, (hidden, details))),
                )),
        )
    }

    /// The name field, errors, conflicts, jobs and the search state.
    fn bars(&self, context: &Context) -> View {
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
                row(
                    8.0,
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
                ),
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
                StackPanel::new().spacing(4.0).children((
                    format!("\"{path}\" already exists. Replaced items go to the trash."),
                    row(
                        8.0,
                        (
                            answer("Replace", Some(Decision::Replace)),
                            answer("Skip", Some(Decision::Skip)),
                            answer("Keep both", Some(Decision::KeepBoth)),
                            answer("Cancel", None),
                        ),
                    ),
                )),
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
                row(
                    8.0,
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
                ),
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
                row(
                    8.0,
                    (
                        label(format!(
                            "Results for \"{}\" in subfolders: {count}, {state}",
                            search.text
                        )),
                        button(context, "Close search", true, || Message::EndSearch),
                    ),
                ),
            ));
        }
        if bars.is_empty() {
            return View::empty();
        }
        StackPanel::new()
            .spacing(4.0)
            .margin(Thickness::xy(12.0, 6.0))
            .keyed_children(bars)
    }

    fn status(&self, palette: &Palette) -> View {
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
            TextBlock::new()
                .vertical_alignment(VerticalAlignment::Center)
                .font_size(12.0)
                .foreground(brush(color))
                .max_lines(1)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .text(text)
        };
        Border::new()
            .height(28.0)
            .padding(Thickness::xy(8.0, 0.0))
            .border_brush(brush(palette.border))
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .content(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        beside(0, text(count, palette.muted)),
                        beside(1, text(self.error.clone().unwrap_or_default(), palette.red)),
                    )),
            )
    }

    fn dialog(&self, context: &Context) -> View {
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

/// The width of the tab area in a window of this width.
fn title_content_width(window: f64) -> f64 {
    (window - TITLE_BAR_RESERVED).max(320.0)
}

/// The room for tabs, beside the new tab button and the menu of all tabs.
fn tab_room(window: f64, overflow: bool) -> f64 {
    let buttons = if overflow { 2.0 } else { 1.0 };
    title_content_width(window) - buttons * NEW_TAB_ROOM
}

/// The tabs on the bar: all of them, or the page holding the active one.
fn shown_tabs(window: f64, count: usize, active: usize) -> std::ops::Range<usize> {
    let narrowest = MIN_TAB_WIDTH + TAB_SPACING;
    if count <= (tab_room(window, false) / narrowest) as usize {
        return 0..count;
    }
    let fit = ((tab_room(window, true) / narrowest) as usize).max(1);
    let start = (active / fit * fit).min(count.saturating_sub(fit));
    start..(start + fit).min(count)
}

/// Tabs share the room, so that all those shown fit.
fn tab_width(window: f64, shown: usize, overflow: bool) -> f64 {
    (tab_room(window, overflow) / shown.max(1) as f64 - TAB_SPACING)
        .floor()
        .clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
}

#[cfg(test)]
mod tab_tests {
    use super::*;

    #[test]
    fn shown_tabs_always_fit_and_hold_the_active_one() {
        for window in [800.0, 1100.0, 1920.0] {
            for count in 1..60 {
                for active in 0..count {
                    let shown = shown_tabs(window, count, active);
                    assert!(shown.contains(&active) && shown.end <= count);
                    let overflow = shown.len() < count;
                    let width = tab_width(window, shown.len(), overflow);
                    let used = shown.len() as f64 * (width + TAB_SPACING);
                    assert!(used <= tab_room(window, overflow));
                }
            }
        }
    }
}
