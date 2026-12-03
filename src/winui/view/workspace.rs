//! The page of the files: the sidebar, the bars, the folder and its details.

use windows_reactor::*;

use super::{Context, RAIL_WIDTH};
use crate::settings::ViewMode;
use crate::winui::FileManager;
use crate::winui::ui::{at, edged};

impl FileManager {
    /// The sidebar beside the bars, the list or start page, and the details.
    pub(super) fn files_page(&self, context: &Context) -> View {
        let settings = self.store.get();
        let palette = self.palette();
        let home = self.drives_shown();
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
                edged(palette.subtle_border, Thickness::new(1.0, 0.0, 0.0, 0.0))
                    .grid_column(1)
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
}
