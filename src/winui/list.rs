//! The file list with its column headers. Only the rows on screen are built.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use windows_reactor::*;

#[path = "columns.rs"]
pub(super) mod columns;

/// A press on a column header, until it is released.
pub(super) struct ColumnDrag {
    pub(super) key: &'static str,
    pub(super) sort: SortKey,
    pub(super) start_x: f64,
    pub(super) start_width: u32,
    pub(super) grip: bool,
    pub(super) over: Option<&'static str>,
    pub(super) moved: bool,
}

use super::drop::Targets;
use super::theme::{
    CONTROL_HEIGHT_LG, CONTROL_HEIGHT_MD, CONTROL_HEIGHT_SM, Palette, RADIUS_SM, brush,
};
use super::ui::{accent_mark, at, caption, edged, ellipsis, empty_state, rule, surface};
use super::view::Context;
use super::{FileManager, Message, icons};
use crate::fs::{self, DateStyle, SizeUnits, SortKey};
use crate::settings::Settings;

/// The space beside a row, and then beside its columns.
const INSET: f64 = 8.0;
const GAP: f64 = 12.0;
const CHECK_SIZE: f64 = 16.0;
/// A press this far from the left edge of a row is on its check box.
pub(super) const CHECK_EDGE: f64 = 2.0 * INSET + CHECK_SIZE + GAP / 2.0;

#[derive(Clone, Copy)]
enum Column {
    Name,
    Type,
    Created,
    Modified,
    Size,
}

impl Column {
    fn title(self) -> &'static str {
        match self {
            Column::Name => "Name",
            Column::Type => "Type",
            Column::Created => "Created",
            Column::Modified => "Modified",
            Column::Size => "Size",
        }
    }

    fn key(self) -> SortKey {
        match self {
            Column::Name => SortKey::Name,
            Column::Type => SortKey::Type,
            Column::Created => SortKey::Created,
            Column::Modified => SortKey::Modified,
            Column::Size => SortKey::Size,
        }
    }

    /// The key used in the settings for the order and widths.
    fn id(self) -> &'static str {
        match self {
            Column::Name => "name",
            Column::Type => "type",
            Column::Created => "created",
            Column::Modified => "modified",
            Column::Size => "size",
        }
    }

    fn from_id(id: &str) -> Option<Column> {
        [
            Column::Name,
            Column::Type,
            Column::Created,
            Column::Modified,
            Column::Size,
        ]
        .into_iter()
        .find(|column| column.id() == id)
    }

    /// Whether the column is shown. The name always is.
    fn shown(self, settings: &Settings) -> bool {
        match self {
            Column::Name => true,
            Column::Type => settings.show_type,
            Column::Created => settings.show_created,
            Column::Modified => settings.show_modified,
            Column::Size => settings.show_size,
        }
    }

    fn width(self, settings: &Settings) -> GridLength {
        match self {
            Column::Name => GridLength::STAR,
            _ => GridLength::Pixel(f64::from(columns::width_of(
                &settings.column_widths,
                self.id(),
            ))),
        }
    }

    fn alignment(self) -> HorizontalAlignment {
        match self {
            Column::Size => HorizontalAlignment::Right,
            _ => HorizontalAlignment::Left,
        }
    }
}

/// The settings that decide how a row looks, small enough for the rows to keep.
#[derive(Clone, Copy)]
struct RowStyle {
    relative_dates: bool,
    date_style: DateStyle,
    show_extensions: bool,
    colored_icons: bool,
    size_units: SizeUnits,
    striped_rows: bool,
}

impl RowStyle {
    fn new(settings: &Settings) -> Self {
        Self {
            relative_dates: settings.relative_dates,
            date_style: settings.date_style,
            show_extensions: settings.show_extensions,
            colored_icons: settings.colored_icons,
            size_units: settings.size_units,
            striped_rows: settings.striped_rows,
        }
    }
}

/// A secondary column: smaller and dimmer than the name.
fn cell(column: i32, text: String, alignment: HorizontalAlignment, palette: &Palette) -> View {
    caption(palette.muted)
        .grid_column(column)
        .vertical_alignment(VerticalAlignment::Center)
        .horizontal_alignment(alignment)
        .max_lines(1)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .text(text)
        .into()
}

/// A drawn check box: a press on it is handled by its row.
fn check_box(checked: bool, shown: bool, palette: &Palette) -> View {
    let (fill, edge, mark) = if checked {
        (
            palette.accent,
            palette.accent,
            icons::show(icons::CHECK, palette.on_accent, 12.0),
        )
    } else {
        (Color::transparent(), palette.input, View::empty())
    };
    surface(RADIUS_SM, brush(fill), brush(edge))
        .width(CHECK_SIZE)
        .height(CHECK_SIZE)
        .opacity(if shown { 1.0 } else { 0.0 })
        .vertical_alignment(VerticalAlignment::Center)
        .content(mark)
}

impl FileManager {
    /// What stands in place of the items when there are none to show.
    pub(super) fn empty_listing(&self) -> Option<View> {
        let (icon, title, hint) = if self.loading {
            (icons::REFRESH, "Loading…", "Reading the folder.")
        } else if !self.visible.is_empty() {
            return None;
        } else if !self.filter.is_empty() {
            (
                icons::SEARCH_X,
                "No matching items",
                "Press Ctrl+F to change the filter.",
            )
        } else {
            let hint = if self.search.is_some() {
                "Press Escape to end the search."
            } else {
                "Press Ctrl+Shift+N for a new folder, or Ctrl+V to paste."
            };
            (icons::FOLDER_OPEN, "This folder is empty", hint)
        };
        Some(empty_state(&self.palette(), icon, title, hint))
    }

    pub(super) fn list(&self, context: &Context, width: f64) -> View {
        let settings = self.store.get();
        let palette = self.palette();
        // The saved order, then the shown columns in that order.
        let columns: Vec<Column> = columns::normalize(&settings.column_order)
            .iter()
            .filter_map(|key| Column::from_id(key))
            .filter(|column| column.shown(settings))
            .collect();
        let check = settings.item_checkboxes;
        let first = i32::from(check);
        let mut tracks: Vec<GridLength> = Vec::new();
        if check {
            tracks.push(GridLength::Pixel(CHECK_SIZE));
        }
        tracks.extend(columns.iter().map(|column| column.width(settings)));
        let height = if settings.compact_rows {
            CONTROL_HEIGHT_SM
        } else {
            CONTROL_HEIGHT_LG
        };

        let mut titles: Vec<KeyedView> = Vec::new();
        if check {
            let all = !self.visible.is_empty() && self.selection.len() == self.visible.len();
            let sender = context.sender();
            titles.push(KeyedView::new(
                "check",
                Border::new()
                    .grid_column(0)
                    .background(brush(Color::transparent()))
                    .on_pointer_pressed(move |_: PointerEventInfo| {
                        sender.send(if all {
                            Message::ClearSelection
                        } else {
                            Message::SelectAll
                        });
                    })
                    .content(check_box(all, true, &palette)),
            ));
        }
        for (index, column) in columns.iter().enumerate() {
            let key = column.key();
            let sorted = settings.sort_key == key;
            // Where the dragged column would land.
            let target = self.column_drag.as_ref().is_some_and(|drag| {
                drag.moved
                    && !drag.grip
                    && drag.key != column.id()
                    && drag.over == Some(column.id())
            });
            let arrow = if !sorted {
                View::empty()
            } else if settings.ascending {
                icons::show(icons::CHEVRON_UP, palette.muted, 12.0)
            } else {
                icons::show(icons::CHEVRON_DOWN, palette.muted, 12.0)
            };
            let id = column.id();
            let sender = context.sender();
            let enter_sender = context.sender();
            let move_sender = context.sender();
            let release_sender = context.sender();
            titles.push(KeyedView::new(
                column.title(),
                Border::new()
                    .grid_column(first + index as i32)
                    .corner_radius(CornerRadius::uniform(RADIUS_SM))
                    .background(brush(if target {
                        palette.accent_soft
                    } else {
                        Color::transparent()
                    }))
                    .capture_pointer_on_press(true)
                    .on_pointer_pressed(move |pointer: PointerEventInfo| {
                        sender.send(Message::ColumnPress {
                            key: id,
                            sort: key,
                            x: pointer.window_x,
                            grip: false,
                        });
                    })
                    .on_pointer_entered(move |_: PointerEventInfo| {
                        enter_sender.send(Message::ColumnOver(id));
                    })
                    .on_pointer_moved(move |pointer: PointerEventInfo| {
                        if pointer.is_left_button_pressed {
                            move_sender.send(Message::ColumnMove(pointer.window_x));
                        }
                    })
                    .on_pointer_released(move |_: PointerEventInfo| {
                        release_sender.send(Message::ColumnRelease);
                    })
                    .content(
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(4.0)
                            .horizontal_alignment(column.alignment())
                            .vertical_alignment(VerticalAlignment::Center)
                            .children((
                                TextBlock::new()
                                    .font_size(12.0)
                                    .font_weight(if sorted {
                                        FontWeight::SEMI_BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .foreground(brush(if sorted {
                                        palette.foreground
                                    } else {
                                        palette.muted
                                    }))
                                    .text(column.title()),
                                arrow,
                            )),
                    ),
            ));
            if !matches!(column, Column::Name) {
                // The right edge of the column: drag it to resize.
                let grip_down = context.sender();
                let grip_move = context.sender();
                let grip_up = context.sender();
                titles.push(KeyedView::new(
                    format!("grip-{id}"),
                    Border::new()
                        .grid_column(first + index as i32)
                        .width(6.0)
                        .height(CONTROL_HEIGHT_MD)
                        .horizontal_alignment(HorizontalAlignment::Right)
                        .background(brush(Color::transparent()))
                        .capture_pointer_on_press(true)
                        .on_pointer_pressed(move |pointer: PointerEventInfo| {
                            grip_down.send(Message::ColumnPress {
                                key: id,
                                sort: key,
                                x: pointer.window_x,
                                grip: true,
                            });
                        })
                        .on_pointer_moved(move |pointer: PointerEventInfo| {
                            if pointer.is_left_button_pressed {
                                grip_move.send(Message::ColumnMove(pointer.window_x));
                            }
                        })
                        .on_pointer_released(move |_: PointerEventInfo| {
                            grip_up.send(Message::ColumnRelease);
                        })
                        // A faint line shows where to take hold.
                        .content(
                            rule(palette.subtle_border)
                                .width(1.0)
                                .height(16.0)
                                .horizontal_alignment(HorizontalAlignment::Right)
                                .vertical_alignment(VerticalAlignment::Center),
                        ),
                ));
            }
        }
        let header = edged(palette.subtle_border, Thickness::new(0.0, 0.0, 0.0, 1.0))
            .height(CONTROL_HEIGHT_MD)
            .width(width)
            .horizontal_alignment(HorizontalAlignment::Left)
            .padding(Thickness::xy(2.0 * INSET, 0.0))
            .content(
                Grid::new()
                    .columns(tracks.clone())
                    .column_spacing(GAP)
                    .keyed_children(titles),
            );

        let entries = self.entries.clone();
        let visible = self.visible.clone();
        // Only listed rows ask, and what is filtered out is never selected.
        let selected = self.selection.clone();
        // Items that were cut look faded until they are pasted.
        let cut: HashSet<PathBuf> = self.clipboard.cut_paths().iter().cloned().collect();
        let style = RowStyle::new(settings);
        let hovered = self.hovered.clone();
        let targets = Targets::new(context);
        let lead = self.selection.lead().map(|path| path.to_path_buf());
        let focus = self.row_focus.clone();
        let sizes = self.sizes.known.clone();
        let sender = context.sender();
        let key_entries = entries.clone();
        let key_visible = visible.clone();
        let source = VirtualSource::new(
            self.revision,
            visible.len(),
            move |index: usize| {
                key_entries[key_visible[index]]
                    .path
                    .to_string_lossy()
                    .into_owned()
            },
            move |index: usize| {
                let entry = &entries[visible[index]];
                let chosen = selected.contains(&entry.path);
                let over = hovered.as_ref() == Some(&entry.path);
                let faded = entry.is_hidden || cut.contains(&entry.path);
                let date = |time: Option<SystemTime>| {
                    time.map(|time| fs::format_date(time, style.relative_dates, style.date_style))
                        .unwrap_or_default()
                };
                let mut cells: Vec<KeyedView> = Vec::new();
                if check {
                    cells.push(KeyedView::new(
                        "check",
                        Border::new().grid_column(0).content(check_box(
                            chosen,
                            chosen || over,
                            &palette,
                        )),
                    ));
                }
                for (position, column) in columns.iter().enumerate() {
                    let position = first + position as i32;
                    let side = column.alignment();
                    let view = match column {
                        Column::Name => {
                            let name = fs::display_name(entry, style.show_extensions);
                            Grid::new()
                                .grid_column(position)
                                .opacity(if faded { 0.55 } else { 1.0 })
                                .columns([GridLength::Pixel(24.0), GridLength::STAR])
                                .children((
                                    Border::new()
                                        .horizontal_alignment(HorizontalAlignment::Left)
                                        .vertical_alignment(VerticalAlignment::Center)
                                        .content(icons::of_entry(
                                            entry,
                                            &palette,
                                            style.colored_icons,
                                            16.0,
                                        )),
                                    ellipsis()
                                        .grid_column(1)
                                        .vertical_alignment(VerticalAlignment::Center)
                                        .text(name.to_string()),
                                ))
                        }
                        Column::Type => cell(position, fs::kind_label(entry), side, &palette),
                        Column::Created => cell(position, date(entry.created), side, &palette),
                        Column::Modified => cell(position, date(entry.modified), side, &palette),
                        Column::Size => {
                            let size = match sizes.get(&entry.path) {
                                _ if !entry.is_dir => fs::format_size(entry.size, style.size_units),
                                Some(Some(bytes)) => fs::format_size(*bytes, style.size_units),
                                Some(None) => "…".into(),
                                None => String::new(),
                            };
                            cell(position, size, side, &palette)
                        }
                    };
                    cells.push(KeyedView::new(column.title(), view));
                }
                // The coloured part is inset from the edges and rounded.
                let fill = if chosen {
                    palette.accent_soft
                } else if over || (style.striped_rows && index % 2 == 1) {
                    palette.hover
                } else {
                    Color::transparent()
                };
                let pill = if chosen {
                    palette.accent
                } else {
                    Color::transparent()
                };
                // One copy of the path, shared by the handlers of the row.
                let pressed: Rc<Path> = entry.path.as_path().into();
                let press_sender = sender.clone();
                let entered = pressed.clone();
                let enter_sender = sender.clone();
                let left = pressed.clone();
                let leave_sender = sender.clone();
                let released = pressed.clone();
                let release_sender = sender.clone();
                let move_sender = sender.clone();
                // Holds the keyboard on the lead row and scrolls it into view.
                let holder: View = if lead.as_ref() == Some(&entry.path) {
                    Button::new()
                        .element_ref(&focus)
                        .opacity(0.0)
                        .width(1.0)
                        .height(1.0)
                        .min_width(0.0)
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .into()
                } else {
                    View::empty()
                };
                let row = Border::new()
                    .height(height)
                    .width(width)
                    .padding(Thickness::xy(INSET, 1.0))
                    // Transparent, so that presses beside the text count too.
                    .background(brush(Color::transparent()))
                    .on_pointer_pressed(move |pointer: PointerEventInfo| {
                        press_sender.send(Message::Pressed(pressed.to_path_buf(), pointer));
                    })
                    .on_pointer_entered(move |_: PointerEventInfo| {
                        enter_sender.send(Message::Hover(entered.to_path_buf()));
                    })
                    .on_pointer_exited(move |_: PointerEventInfo| {
                        leave_sender.send(Message::Unhover(left.to_path_buf()));
                    })
                    .on_pointer_released(move |_: PointerEventInfo| {
                        release_sender.send(Message::Released(released.to_path_buf()));
                    })
                    .on_pointer_moved(move |pointer: PointerEventInfo| {
                        if pointer.is_left_button_pressed {
                            move_sender.send(Message::Moved(pointer));
                        }
                    })
                    .content(
                        Border::new()
                            .corner_radius(CornerRadius::uniform(RADIUS_SM))
                            .background(brush(fill))
                            .content(
                                Grid::new().children((
                                    accent_mark(16.0, pill)
                                        .horizontal_alignment(HorizontalAlignment::Left),
                                    Grid::new()
                                        .columns(tracks.clone())
                                        .column_spacing(GAP)
                                        .margin(Thickness::xy(INSET, 0.0))
                                        .keyed_children(cells),
                                    holder,
                                )),
                            ),
                    );
                // Files dropped on a folder row go into that folder.
                if entry.is_dir && !entry.is_broken {
                    targets.surface(entry.path.clone()).content(row)
                } else {
                    row
                }
            },
        );
        let empty = match self.empty_listing() {
            Some(empty) => Border::new().grid_row(1).content(empty),
            None => at(1, View::empty()),
        };
        let sender = context.sender();
        let body = Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((
                at(0, header),
                ScrollViewer::new()
                    .grid_row(1)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .content(ItemsRepeater::new().virtual_source(source)),
                empty,
            ));
        self.droppable(context, self.current.clone())
            .background(brush(Color::transparent()))
            .on_pointer_pressed(move |pointer: PointerEventInfo| {
                sender.send(Message::ListMenu(pointer));
            })
            .content(body)
    }
}
