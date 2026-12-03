//! The window frame: title bar with tabs, navigation, commands and messages.

mod command_bar;
mod notices;
mod path_bar;
mod status;
mod title_bar;
mod workspace;

use windows_reactor::*;

use super::theme::{Palette, brush};
use super::ui::{at, column};
use super::{FileManager, Message};
use crate::settings::ThemeChoice;

pub(super) const WINDOW_SIZE: (f64, f64) = (1100.0, 700.0);

/// The width of the window buttons and the space around the title bar content.
/// The width of the sidebar while it only holds its buttons.
const RAIL_WIDTH: f64 = 56.0;

pub(super) type Context<'a> = ViewContext<FileManager>;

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
}
