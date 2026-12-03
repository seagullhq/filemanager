//! The title bar, which holds the tabs.

use windows_reactor::*;

use super::Context;
use crate::fs;
use crate::winui::tabs::folder_label;
use crate::winui::theme::{
    CONTROL_HEIGHT_LG, CONTROL_HEIGHT_MD, Palette, RADIUS_LG, SPACE_XS, brush,
};
use crate::winui::ui::{beside, ellipsis, ghost, list_button, tool};
use crate::winui::{FileManager, Message, icons};

/// What the title bar keeps for itself: its padding, the drag region it
/// reserves, and the min, max and close buttons. Wider content gets clipped.
const TITLE_BAR_RESERVED: f64 = 280.0;
/// The room for the new tab button and the spacing around it.
const NEW_TAB_ROOM: f64 = 48.0;
const TAB_SPACING: f64 = 4.0;
const MAX_TAB_WIDTH: f64 = 220.0;
/// The narrowest a tab gets; more tabs than fit go in a menu.
const MIN_TAB_WIDTH: f64 = 48.0;

impl FileManager {
    /// The title bar holds the tabs alone.
    pub(super) fn title_bar(&self, context: &Context, palette: &Palette) -> View {
        let content = Border::new()
            .height(48.0)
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
            let select = list_button(palette, CONTROL_HEIGHT_MD)
                .on_click(context.callback(move |()| Message::SwitchTab(index)))
                .content(
                    Grid::new()
                        .columns([GridLength::Auto, GridLength::STAR])
                        .column_spacing(8.0)
                        .children((
                            icons::show(
                                icon,
                                if active {
                                    palette.accent
                                } else {
                                    palette.muted
                                },
                                16.0,
                            ),
                            ellipsis()
                                .grid_column(1)
                                .vertical_alignment(VerticalAlignment::Center)
                                .foreground(brush(color))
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
                .height(CONTROL_HEIGHT_LG)
                // The close button keeps the same room at the right as above.
                .padding(Thickness::new(SPACE_XS, 0.0, 2.0, 0.0))
                .corner_radius(CornerRadius::new(RADIUS_LG, RADIUS_LG, 0.0, 0.0))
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
                .height(CONTROL_HEIGHT_MD)
                .vertical_alignment(VerticalAlignment::Bottom)
                .margin(Thickness::new(0.0, 0.0, 0.0, 2.0))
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
                // Centred on the height of a tab, like the close buttons.
                Border::new()
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 2.0))
                    .content(tool(context, palette, icons::PLUS, "New tab", true, || {
                        Message::NewTab
                    })),
            ))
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
