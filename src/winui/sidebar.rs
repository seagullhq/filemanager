//! The sidebar: the window buttons around shortcuts to pinned folders, user
//! folders, drives and recent folders. Hidden, it narrows to its buttons.

use std::path::{Path, PathBuf};

use windows_reactor::*;

use super::commands::Command;
use super::tabs::folder_label;
use super::theme::brush;
use super::view::{Context, chosen, ghost, tool};
use super::{FileManager, Message, icons};

const ROW_HEIGHT: f64 = 30.0;
/// A drive also shows how full it is.
const DRIVE_HEIGHT: f64 = 36.0;
/// The sidebar lists only the newest recent folders; the rest would hide them.
const SHOWN_RECENT: usize = 5;

pub fn place_icon(name: &str) -> icons::Icon {
    match name {
        "User folder" => icons::USER,
        "Desktop" => icons::MONITOR,
        "Documents" => icons::FILE_TEXT,
        "Downloads" => icons::DOWNLOAD,
        "Pictures" => icons::IMAGE,
        "Music" => icons::MUSIC,
        "Videos" => icons::VIDEO,
        _ => icons::FOLDER,
    }
}

/// A row of the sidebar.
struct Item {
    icon: icons::Icon,
    label: String,
    active: bool,
    /// The used part of a drive, from 0 to 1.
    used: Option<f64>,
}

impl FileManager {
    /// The mark of the active row, an icon and a name.
    fn row_button(&self, item: Item) -> (Button, View) {
        let palette = self.palette();
        let (mark, color) = if item.active {
            (palette.accent, palette.accent)
        } else {
            (Color::transparent(), palette.muted)
        };
        let height = if item.used.is_some() {
            DRIVE_HEIGHT
        } else {
            ROW_HEIGHT
        };
        let width = f64::from(self.store.get().sidebar_width.clamp(140, 400));
        // The width left beside the mark, the icon and the paddings.
        let text_width = width - 74.0;
        let name = TextBlock::new()
            // The padding of the button leaves a pixel too little for a line.
            .margin(Thickness::xy(0.0, -2.0))
            .max_lines(1)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .text(item.label);
        let text: View = match item.used {
            None => name.width(text_width).into(),
            Some(used) => StackPanel::new().width(text_width).spacing(3.0).children((
                name,
                Border::new()
                    .height(3.0)
                    .corner_radius(CornerRadius::uniform(1.5))
                    .background(brush(palette.input))
                    .content(
                        Border::new()
                            .width(text_width * used.clamp(0.0, 1.0))
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .corner_radius(CornerRadius::uniform(1.5))
                            .background(brush(palette.accent)),
                    ),
            )),
        };
        let content = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                Border::new()
                    .width(3.0)
                    .height(14.0)
                    .corner_radius(CornerRadius::uniform(1.5))
                    .vertical_alignment(VerticalAlignment::Center)
                    .background(brush(mark)),
                icons::show(item.icon, color, 16.0),
                Border::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(text),
            ));
        let button = ghost(&palette)
            .height(height)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Left);
        (button, content)
    }

    /// A row that opens a folder.
    fn folder_row(
        &self,
        context: &Context,
        icon: icons::Icon,
        label: String,
        path: &Path,
        used: Option<f64>,
    ) -> View {
        let active = path == self.current && !self.settings_open;
        let (button, content) = self.row_button(Item {
            icon,
            label,
            active,
            used,
        });
        let target = path.to_path_buf();
        let button = button
            .on_click(context.callback(move |()| Message::Go(target.clone())))
            .content(content);
        if path.as_os_str().is_empty() {
            return chosen(active, self.palette().sidebar_active, button);
        }
        let button = button.tooltip(path.display().to_string());
        let surface = chosen(active, self.palette().sidebar_active, button);
        let mut menu = vec![
            Some(Command::Open),
            Some(Command::OpenInNewTab),
            Some(Command::Terminal),
            None,
            Some(Command::Pin),
        ];
        if icon == icons::CLOCK {
            menu.push(Some(Command::ClearRecent));
        }
        let sender = context.sender();
        let folder = path.to_path_buf();
        self.droppable(context, folder.clone())
            .on_pointer_pressed(move |pointer: PointerEventInfo| {
                if pointer.is_right_button_pressed {
                    sender.send(Message::SidebarMenu(menu.clone(), folder.clone(), pointer));
                }
            })
            .content(surface)
    }

    /// A heading that shows or hides the rows below it.
    fn section(
        &self,
        context: &Context,
        items: &mut Vec<KeyedView>,
        title: &'static str,
        rows: Vec<(String, View)>,
    ) {
        if rows.is_empty() {
            return;
        }
        let palette = self.palette();
        let closed = self.collapsed.contains(title);
        let arrow = if closed {
            icons::CHEVRON_RIGHT
        } else {
            icons::CHEVRON_DOWN
        };
        let heading = ghost(&palette)
            .height(26.0)
            .margin(Thickness::new(0.0, 6.0, 0.0, 0.0))
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Left)
            .on_click(context.callback(move |()| Message::ToggleSection(title)))
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(6.0)
                    .children((
                        TextBlock::new()
                            .vertical_alignment(VerticalAlignment::Center)
                            .font_size(12.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .foreground(brush(palette.muted))
                            .text(title),
                        icons::show(arrow, palette.muted, 12.0),
                    )),
            );
        items.push(KeyedView::new(format!("heading {title}"), heading));
        if !closed {
            items.extend(
                rows.into_iter()
                    .map(|(key, row)| KeyedView::new(format!("{title} {key}"), row)),
            );
        }
    }

    /// Shows or hides the sidebar; on the settings page, leads back.
    fn leading_button(&self, context: &Context) -> View {
        let palette = self.palette();
        if self.settings_open {
            return tool(
                context,
                &palette,
                icons::ARROW_LEFT,
                "Back to files",
                true,
                || Message::ToggleSettings,
            );
        }
        let show = !self.store.get().show_sidebar;
        tool(
            context,
            &palette,
            icons::PANEL_LEFT,
            "Toggle sidebar",
            true,
            move || Message::Change(Box::new(move |s| s.show_sidebar = show)),
        )
    }

    /// The buttons of the sidebar in a narrow column.
    pub(super) fn rail(&self, context: &Context) -> View {
        let palette = self.palette();
        let settings = tool(context, &palette, icons::SETTINGS, "Settings", true, || {
            Message::ToggleSettings
        });
        let centred = |row: i32, child: View| {
            Border::new()
                .grid_row(row)
                .horizontal_alignment(HorizontalAlignment::Center)
                .content(child)
        };
        self.side_frame(
            Grid::new()
                .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .margin(Thickness::xy(0.0, 8.0))
                .children((
                    centred(0, self.leading_button(context)),
                    centred(2, chosen(self.settings_open, palette.active, settings)),
                )),
        )
    }

    /// The surface of the sidebar, with the line beside it.
    fn side_frame(&self, content: impl Into<View>) -> View {
        Border::new()
            .border_brush(brush(self.palette().border))
            .border_thickness(Thickness::new(0.0, 0.0, 1.0, 0.0))
            .content(content)
    }

    pub(super) fn sidebar(&self, context: &Context) -> View {
        let settings = self.store.get();
        let palette = self.palette();
        let home = self.folder_row(context, icons::HOUSE, "Home".into(), Path::new(""), None);
        let mut items = vec![KeyedView::new("home", home)];
        let folder = |icon, label: String, path: &PathBuf| {
            let row = self.folder_row(context, icon, label, path, None);
            (path.display().to_string(), row)
        };

        // Not checked on disk here: a pin may be on a drive that is away.
        let pinned = settings
            .pinned
            .iter()
            .map(|path| folder(icons::PIN, folder_label(path), path))
            .collect();
        self.section(context, &mut items, "Pinned", pinned);

        if settings.show_places {
            let places = self
                .places
                .iter()
                .map(|(name, path)| folder(place_icon(name), name.to_string(), path))
                .collect();
            self.section(context, &mut items, "Places", places);
        }

        if settings.show_drives {
            let drives = self
                .drives
                .iter()
                .map(|path| {
                    let root = path.display().to_string();
                    let letter = root.trim_end_matches('\\');
                    let info = self.drive_info.get(path);
                    let label = match info.and_then(|info| info.name.as_deref()) {
                        Some(name) => format!("{name} ({letter})"),
                        None => format!("Local disk ({letter})"),
                    };
                    let used = info
                        .filter(|info| info.total > 0)
                        .map(|info| 1.0 - info.free as f64 / info.total as f64);
                    let row = self.folder_row(context, icons::HARD_DRIVE, label, path, used);
                    (root, row)
                })
                .collect();
            self.section(context, &mut items, "Drives", drives);
        }

        if settings.show_recent {
            // A folder that has a row above is not listed twice.
            let listed = |path: &PathBuf| {
                settings.pinned.contains(path)
                    || (settings.show_places && self.places.iter().any(|(_, p)| p == path))
                    || (settings.show_drives && self.drives.contains(path))
            };
            let recent = settings
                .recent
                .iter()
                .filter(|path| !listed(path))
                .take(settings.recent_limit.min(SHOWN_RECENT))
                .map(|path| folder(icons::CLOCK, folder_label(path), path))
                .collect();
            self.section(context, &mut items, "Recent", recent);
        }

        let (button, content) = self.row_button(Item {
            icon: icons::SETTINGS,
            label: "Settings".into(),
            active: false,
            used: None,
        });
        let open_settings = button
            .automation_name("Settings")
            .on_click(context.callback(|()| Message::ToggleSettings))
            .content(content);

        self.side_frame(
            Grid::new()
                .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .children((
                    Border::new()
                        .grid_row(0)
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .margin(Thickness::new(8.0, 8.0, 8.0, 4.0))
                        .content(self.leading_button(context)),
                    ScrollViewer::new().grid_row(1).content(
                        StackPanel::new()
                            .spacing(1.0)
                            .margin(Thickness::new(8.0, 0.0, 8.0, 8.0))
                            .keyed_children(items),
                    ),
                    Border::new()
                        .grid_row(2)
                        .padding(Thickness::xy(8.0, 6.0))
                        .border_brush(brush(palette.border))
                        .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                        .content(open_settings),
                )),
        )
    }
}
