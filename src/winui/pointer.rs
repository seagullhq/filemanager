//! Presses of the pointer: on rows, on column headers and for menus.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use windows_reactor::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_SHIFT};

use super::commands::Command;
use super::focus::key_down;
use super::list::{self, columns};
use super::overlays::ContextMenu;
use super::{DOUBLE_CLICK, FileManager, Message};
use crate::fs::SortKey;

impl FileManager {
    pub(super) fn column_press(&mut self, key: &'static str, sort: SortKey, x: f64, grip: bool) {
        let start_width = columns::width_of(&self.store.get().column_widths, key);
        self.column_drag = Some(list::ColumnDrag {
            key,
            sort,
            start_x: x,
            start_width,
            grip,
            over: None,
            moved: false,
        });
    }

    pub(super) fn column_move(&mut self, x: f64) {
        if let Some(drag) = self.column_drag.as_mut() {
            let delta = (x - drag.start_x).round() as i32;
            if drag.grip {
                let width = columns::resize(drag.start_width, delta);
                let key = drag.key;
                self.store.update(|s| {
                    s.column_widths.insert(key.to_string(), width);
                });
            } else if delta.abs() > 4 {
                drag.moved = true;
            }
        }
    }

    pub(super) fn column_release(&mut self) {
        if let Some(drag) = self.column_drag.take() {
            if drag.grip {
                // Resizing already saved the width.
            } else if drag.moved {
                if let Some(over) = drag.over {
                    let order = columns::normalize(&self.store.get().column_order);
                    let from = order.iter().position(|k| k == drag.key);
                    let to = order.iter().position(|k| k == over);
                    if let (Some(from), Some(to)) = (from, to) {
                        let order = columns::move_column(&order, from, to);
                        self.store.update(|s| s.column_order = order);
                    }
                }
            } else {
                self.store.update(|s| {
                    s.ascending = s.sort_key != drag.sort || !s.ascending;
                    s.sort_key = drag.sort;
                });
                self.resort();
            }
        }
    }

    pub(super) fn press(
        &mut self,
        path: PathBuf,
        pointer: PointerEventInfo,
        context: &ComponentContext<Self>,
    ) {
        let control = key_down(VK_CONTROL);
        let shift = key_down(VK_SHIFT);
        if pointer.is_right_button_pressed {
            return self.handle(Message::RowMenu(path, pointer), context);
        }
        if pointer.is_middle_button_pressed {
            let folder = self.entries.iter().any(|e| e.path == path && e.is_dir);
            if folder && self.store.get().middle_click {
                self.open_in_new_tab(path, context);
            }
            return;
        }
        if !pointer.is_left_button_pressed {
            return;
        }
        self.focus_later(context);
        // The check box adds and removes one row and never opens it.
        let on_check = self.store.get().item_checkboxes && pointer.x <= list::CHECK_EDGE;
        let control = control || on_check;
        let double = !control
            && !shift
            && self
                .last_press
                .take()
                .is_some_and(|(last, at)| last == path && at.elapsed() <= DOUBLE_CLICK);
        if double || (self.store.get().single_click && !control && !shift) {
            self.open(path, context);
            return;
        }
        let order: Vec<&Path> = self
            .visible
            .iter()
            .map(|&index| self.entries[index].path.as_path())
            .collect();
        // A selected row may start a drag of the whole selection.
        self.collapse = None;
        self.press_origin = (!on_check).then_some((pointer.window_x, pointer.window_y));
        if !shift && !control && self.selection.contains(&path) {
            self.collapse = Some(path.clone());
        } else if shift {
            Arc::make_mut(&mut self.selection).extend_to(&order, &path, control);
        } else if control {
            Arc::make_mut(&mut self.selection).toggle(&path);
        } else {
            Arc::make_mut(&mut self.selection).select(&path);
        }
        self.last_press = Some((path, Instant::now()));
    }

    pub(super) fn open_menu(&mut self, items: Vec<Option<Command>>, pointer: PointerEventInfo) {
        self.command_palette = None;
        self.menu = Some(ContextMenu {
            x: pointer.window_x,
            y: pointer.window_y,
            items,
        });
    }
}
