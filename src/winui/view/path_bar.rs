//! The navigation bar: back and forward, the path and the search field.

use std::path::PathBuf;

use windows_reactor::*;

use super::Context;
use crate::fs;
use crate::winui::theme::{CONTROL_HEIGHT_MD, Palette, RADIUS_SM, SPACE_XS, brush};
use crate::winui::ui::{beside, divider, ghost, input, label, row, strip, surface, tool};
use crate::winui::{FileManager, Message, icons};

/// Long paths drop their middle, so that the current folder stays visible.
const SHOWN_CRUMBS: usize = 3;
const CRUMB_CHARS: usize = 16;

impl FileManager {
    /// The breadcrumbs, or a text field to type a path.
    fn path_bar(&self, context: &Context, palette: &Palette) -> View {
        if self.path_editing {
            return Grid::new()
                .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                .column_spacing(2.0)
                .vertical_alignment(VerticalAlignment::Center)
                .children((
                    input(context, &self.address, "Path", Message::AddressChanged)
                        .element_ref(&self.path_field)
                        .height(CONTROL_HEIGHT_MD)
                        .grid_column(0),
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
                .height(CONTROL_HEIGHT_MD - 2.0)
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
                    icons::show(icons::CHEVRON_RIGHT, palette.text_tertiary, 12.0),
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
                    .font_weight(if index < last {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::SEMI_BOLD
                    })
                    .text(name);
                crumbs.push(KeyedView::new(
                    format!("crumb {index}"),
                    crumb(text.into(), path),
                ));
            }
        }
        let sender = context.sender();
        surface(RADIUS_SM, brush(palette.card), brush(palette.subtle_border))
            .height(CONTROL_HEIGHT_MD)
            .padding(Thickness::xy(SPACE_XS, 0.0))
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

    pub(super) fn navigation(&self, context: &Context, palette: &Palette) -> View {
        let folder = !fs::is_home_page(&self.current);
        let search = if !self.filter.trim().is_empty() {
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
                .column_spacing(SPACE_XS)
                .children((
                    beside(0, buttons),
                    beside(1, self.path_bar(context, palette)),
                    beside(
                        2,
                        input(context, &self.filter, "Search", Message::FilterChanged)
                            .element_ref(&self.search_field)
                            .height(CONTROL_HEIGHT_MD),
                    ),
                    beside(3, search),
                )),
        )
    }
}
