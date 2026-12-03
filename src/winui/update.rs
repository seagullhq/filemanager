//! What each message does.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows_reactor::*;

use super::commands::Command;
use super::focus::next_key;
use super::jobs::listen;
use super::navigation::open_outside;
use super::{Confirm, FileManager, Message, overlays, tools};
use crate::fs;
use crate::ops::{self, Job};
use crate::terminal;

impl FileManager {
    pub(super) fn handle(&mut self, message: Message, context: &ComponentContext<Self>) {
        match message {
            Message::Back => {
                if let Some(path) = self.back.pop() {
                    self.forward
                        .push(std::mem::replace(&mut self.current, path));
                    self.show_current(context);
                }
            }
            Message::Forward => {
                if let Some(path) = self.forward.pop() {
                    self.back.push(std::mem::replace(&mut self.current, path));
                    self.show_current(context);
                }
            }
            // Above the root of a drive is the start page.
            Message::Up => {
                if !fs::is_home_page(&self.current) {
                    let parent = self.current.parent().map(Path::to_path_buf);
                    self.navigate(parent.unwrap_or_default(), context);
                }
            }
            Message::Refresh => {
                self.sizes.forget();
                self.error = None;
                self.search = None;
                self.reload(context);
            }
            Message::Go(path) => self.navigate(path, context),
            Message::AddressChanged(text) => {
                if self.address != text {
                    self.address = text;
                    self.update_suggestions(context);
                }
            }
            Message::SubmitAddress => {
                let path = PathBuf::from(self.address.trim());
                self.path_editing = false;
                self.open(path, context);
            }
            Message::FilterChanged(text) => {
                if self.filter != text {
                    self.filter = text;
                    // Editing the text goes back to filtering the folder.
                    if self.search.as_ref().is_some_and(|s| s.text != self.filter) {
                        self.end_search(context);
                    }
                    self.apply_filter();
                }
            }
            Message::Loaded { generation, result } => self.loaded(generation, result, context),
            Message::DrivesReady(drives) => {
                self.drives = drives;
                self.load_drive_info(context);
                if self.drives_shown() {
                    self.reload(context);
                }
            }
            Message::Pressed(path, pointer) => {
                self.press(path, pointer, context);
                self.load_children(context);
            }
            Message::Hover(path) => self.hovered = Some(path),
            // The next row may report its entry first.
            Message::Unhover(path) => {
                if self.hovered.as_ref() == Some(&path) {
                    self.hovered = None;
                }
            }
            Message::ClipboardWritten(Some(error)) => {
                // What did not reach the clipboard must not look cut.
                self.clipboard.forget();
                self.error = Some(error);
            }
            Message::Opened(error) | Message::ClipboardWritten(error) => {
                if error.is_some() {
                    self.error = error;
                }
            }
            Message::SelectAll => {
                let order: Vec<&Path> = self
                    .visible
                    .iter()
                    .map(|&index| self.entries[index].path.as_path())
                    .collect();
                Arc::make_mut(&mut self.selection).select_all(&order);
            }
            Message::ClearSelection => Arc::make_mut(&mut self.selection).clear(),
            Message::ColumnPress { key, sort, x, grip } => self.column_press(key, sort, x, grip),
            Message::ColumnOver(key) => {
                if let Some(drag) = self.column_drag.as_mut() {
                    drag.over = Some(key);
                }
            }
            Message::ColumnMove(x) => self.column_move(x),
            Message::ColumnRelease => self.column_release(),
            Message::NewFolder => self.run(Command::NewFolder, context),
            Message::NewFile => self.run(Command::NewFile, context),
            Message::Rename => self.run(Command::Rename, context),
            Message::NameChanged(text) => {
                if let Some((_, name)) = &mut self.naming {
                    *name = text;
                }
            }
            Message::ConfirmName => self.confirm_name(context),
            Message::CancelName => {
                self.naming = None;
                self.batch = None;
            }
            Message::Copy { cut } => self.copy(cut, context),
            Message::Paste => self.paste(context),
            Message::Pasted(files) => self.pasted(files, context),
            Message::Trash => self.ask_trash(context),
            Message::AskDelete => {
                let paths = self.selected();
                if !paths.is_empty() {
                    self.confirm = Some(Confirm::Delete(paths));
                }
            }
            Message::DialogClosed(result) => self.dialog_closed(result, context),
            Message::Show(panel) => self.confirm = Some(Confirm::Panel(panel)),
            Message::RemoteText(text) => self.remote_text = text,
            Message::RemoteName(text) => self.remote_name = text,
            Message::RemoteDone(browser, message) => self.remote_done(browser, message),
            Message::RemoteUp => {
                self.remote_run(context, |b, _, _| b.up().map(|()| String::new()));
            }
            Message::RemoteDownload => {
                let name = self.remote_name.clone();
                let target = self.current.clone();
                self.remote_run(context, move |b, cancel, progress| {
                    let path = b.download(&name, &target, progress, cancel)?;
                    Ok(format!("Downloaded to {}", path.display()))
                });
            }
            Message::RemoteUpload => {
                let paths = self.selected();
                self.remote_run(context, move |b, cancel, progress| {
                    for path in &paths {
                        b.upload(path, progress, cancel)?;
                    }
                    Ok(format!("Uploaded {} item(s)", paths.len()))
                });
            }
            Message::RemoteClose => {
                self.remote = None;
                self.remote_listing.clear();
            }
            Message::RemoteCancel => {
                if let Some(cancel) = &self.remote_cancel {
                    cancel.cancel();
                    self.error = Some("Cancelling the transfer".into());
                }
            }
            Message::RemoteMake => {
                let name = self.remote_name.clone();
                self.remote_run(context, move |b, _, _| {
                    b.make_folder(&name).map(|()| format!("Created {name}"))
                });
            }
            Message::RemoteDelete => {
                let name = self.remote_name.clone();
                self.remote_run(context, move |b, _, _| {
                    b.delete(&name).map(|()| format!("Deleted {name}"))
                });
            }
            Message::RemoteRename => match self.remote_name.split_once(" > ") {
                Some((from, to)) => {
                    let (from, to) = (from.trim().to_string(), to.trim().to_string());
                    self.remote_run(context, move |b, _, _| {
                        b.rename(&from, &to).map(|()| format!("Renamed to {to}"))
                    });
                }
                None => self.error = Some("Type old name > new name in the Name field".into()),
            },
            Message::AskRemote => self.ask_remote(),
            Message::AskSecure => self.ask_secure_delete(),
            Message::RecycleBin => self.recycle_bin(context),
            Message::BinFilter(text) => self.bin_filter = text,
            Message::AskSaveSearch => {
                let name = self.filter.clone();
                self.save_search(&name);
            }
            Message::AskSavedSearch => self.confirm = Some(Confirm::SavedSearch),
            Message::SearchName(text) => self.search_name = text,
            Message::SetFolderView(mode) => self.set_folder_view(mode, context),
            Message::Thumbnails(found) => self.thumbs.extend(
                found
                    .into_iter()
                    .map(|(path, bytes)| (path, EncodedImage::new(bytes))),
            ),
            Message::Children(found) => self.children.extend(found),
            Message::BinLoaded(result) => match result {
                Ok(items) => {
                    self.bin_items = items;
                    self.confirm = Some(Confirm::Recycle);
                }
                Err(error) => self.error = Some(error),
            },
            Message::Permissions => self.permissions_panel(context),
            Message::Compare => self.compare_panel(false, context),
            Message::CompareBoth => self.compare_panel(true, context),
            Message::Bookmark => self.toggle_bookmark(),
            Message::Draft(tags, text) => {
                if tags {
                    self.draft_tags = text;
                } else {
                    self.draft_comment = text;
                }
            }
            Message::Preview => self.preview_panel(context),
            Message::LibraryInfo => self.library_editor(),
            Message::Undo => self.submit(Job::Undo, context),
            Message::Redo => self.submit(Job::Redo, context),
            Message::Queue(next) => {
                if let Some((event, events)) = next {
                    self.queue_event(event, context);
                    listen(events, context);
                }
            }
            Message::Tick => {
                self.ticking = false;
                self.tick(context);
            }
            Message::Answer(decision) => self.answer(decision),
            Message::TogglePause(id) => {
                if let Some(job) = self.jobs.iter().find(|job| job.id == id) {
                    job.control.set_paused(!job.control.is_paused());
                }
            }
            Message::Cancel(id) => {
                if let Some(job) = self.jobs.iter().find(|job| job.id == id) {
                    job.control.cancel();
                }
                // Only the oldest job runs, so a pending question is its own.
                if self.jobs.first().is_some_and(|job| job.id == id) {
                    self.answer(None);
                }
            }
            Message::DismissError => self.error = None,
            Message::NewTab => {
                self.settings_open = false;
                self.new_tab(context);
            }
            Message::SwitchTab(index) => {
                self.settings_open = false;
                self.switch_tab(index, context);
            }
            Message::CloseTab(index) => self.close_tab(index, context),
            Message::EditPath(editing) => {
                self.path_editing = editing;
                self.address = self.current.display().to_string();
                self.suggestions.clear();
                if editing {
                    self.focus_later(context);
                }
            }
            Message::ToggleSection(title) => {
                if !self.collapsed.remove(title) {
                    self.collapsed.insert(title);
                }
            }
            Message::ToggleSettings => {
                self.settings_open = !self.settings_open;
                self.settings_query.clear();
            }
            Message::SettingsSection(index) => {
                self.settings_section = index;
                self.settings_query.clear();
            }
            Message::SettingsQuery(text) => self.settings_query = text,
            Message::Change(change) => {
                let watched = self.store.get().auto_refresh;
                self.store.update(change);
                self.apply_index(context);
                self.apply_folder_sizes();
                self.resort();
                if watched != self.store.get().auto_refresh {
                    self.watch_current(context);
                }
            }
            Message::DriveInfo(drive, info) => {
                match info {
                    Some(info) => self.drive_info.insert(drive, info),
                    None => self.drive_info.remove(&drive),
                };
            }
            Message::IndexAddCurrent => {
                let current = self.current.clone();
                if !fs::is_home_page(&current) && !self.store.get().indexed_roots.contains(&current)
                {
                    self.store.update(|s| s.indexed_roots.push(current));
                    self.apply_index(context);
                }
            }
            Message::IndexRemove(root) => {
                self.store
                    .update(|s| s.indexed_roots.retain(|known| *known != root));
                self.apply_index(context);
            }
            Message::IndexRebuild => {
                if let Some(index) = &self.index {
                    for root in self.store.get().indexed_roots.iter() {
                        index.rebuild(root.clone());
                    }
                }
                self.tick_index(context);
            }
            Message::IndexTick => {
                self.index_ticking = false;
                self.tick_index(context);
            }
            Message::Search => self.start_search(context),
            Message::EndSearch => {
                self.filter.clear();
                self.end_search(context);
            }
            Message::Found(generation, next) => self.found(generation, next, context),
            Message::DetailsLoaded(path, details) => {
                if let Some(pane) = self.pane_for(&path) {
                    pane.details = Some(details);
                }
            }
            Message::FolderSized(path, size) => {
                if let Some(pane) = self.pane_for(&path) {
                    pane.folder_size = size;
                }
            }
            Message::Checksum(path, sum) => {
                if let Some(pane) = self.pane_for(&path) {
                    pane.checksum = Some(sum);
                }
            }
            Message::ComputeChecksum => self.compute_checksum(context),
            Message::TogglePin => {
                self.toggle_pin(self.target_folder());
            }
            Message::OpenTerminal => {
                let folder = self.target_folder();
                if let Err(error) = terminal::open(&folder, self.store.get().terminal) {
                    self.error = Some(format!("{error:#}"));
                }
            }
            Message::Compress => {
                let sources = self.selected();
                if !sources.is_empty() {
                    let into = self.current.clone();
                    self.submit(Job::Compress { sources, into }, context);
                }
            }
            Message::Extract => {
                let archives: Vec<_> = self
                    .selected()
                    .into_iter()
                    .filter(|path| ops::is_archive(path))
                    .collect();
                if !archives.is_empty() {
                    let into = self.current.clone();
                    self.submit(Job::Extract { archives, into }, context);
                }
            }
            Message::ColorScheme(scheme) => {
                self.system_dark = scheme == ColorScheme::Dark;
                self.revision += 1;
            }
            Message::Key(key, pressed) => {
                next_key(pressed, context);
                self.key(key, context);
            }
            Message::RowMenu(path, pointer) => {
                // The menu acts on the selection if the row belongs to it.
                if !self.selection.contains(&path) {
                    Arc::make_mut(&mut self.selection).select(&path);
                }
                let targets = self.selection_targets();
                let adaptive = self.store.get().adaptive_menu;
                self.open_menu(overlays::row_menu(&targets, adaptive), pointer);
            }
            Message::ListMenu(pointer) => {
                // A press on a row already opened its menu.
                if pointer.is_right_button_pressed && self.menu.is_none() {
                    Arc::make_mut(&mut self.selection).clear();
                    self.open_menu(overlays::folder_menu(), pointer);
                }
            }
            Message::SidebarMenu(items, path, pointer) => {
                self.menu_target = Some(path);
                self.open_menu(items, pointer);
            }
            Message::MenuRun(command) => {
                self.menu = None;
                match self.menu_target.take() {
                    Some(path) => self.run_on(command, path, context),
                    None => self.run(command, context),
                }
            }
            Message::PaletteRun(command) => self.run_palette(Some(command), context),
            Message::PaletteText(text) => {
                if let Some(palette) = &mut self.command_palette
                    && palette.text != text
                {
                    palette.text = text;
                    palette.chosen = 0;
                }
            }
            Message::CloseOverlay => {
                self.menu = None;
                self.menu_target = None;
                self.command_palette = None;
            }
            Message::Run(command) => self.run(command, context),
            Message::Focus => self.focus_now(),
            Message::Released(path) => {
                self.press_origin = None;
                if self.collapse.take().is_some_and(|row| row == path) {
                    Arc::make_mut(&mut self.selection).select(&path);
                }
            }
            Message::Moved(pointer) => self.drag_moved(pointer, context),
            Message::Dropped(sources, into) => self.dropped(sources, into, context),
            Message::Drag(window, pointer) => self.drag_tick(window, pointer, context),
            Message::Over(folder, entered) => {
                self.over.retain(|path| *path != folder);
                if entered {
                    self.over.push(folder);
                }
            }
            Message::OpenWith => {
                let path = self.target_path();
                // SAFETY: reads the handle of the window of this thread.
                let owner =
                    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }
                        as isize;
                context.spawn_background(move |_| {
                    let error = crate::shell::open_with::show_dialog(Some(owner), &path)
                        .err()
                        .map(|error| format!("{error:#}"));
                    Message::Shell(error)
                });
            }
            Message::Eject => {
                let root = self
                    .current
                    .ancestors()
                    .last()
                    .unwrap_or(&self.current)
                    .to_path_buf();
                context.spawn_background(move |_| {
                    let error = if crate::shell::eject::is_ejectable(&root) {
                        crate::shell::eject::eject(&root)
                            .err()
                            .map(|error| format!("{error:#}"))
                    } else {
                        Some("This drive cannot be ejected".to_string())
                    };
                    Message::Shell(error)
                });
            }
            Message::Shell(error) => {
                if error.is_some() {
                    self.error = error;
                }
            }
            Message::Dragged(error) => {
                self.dragging.clear();
                if error.is_some() {
                    self.error = error;
                }
            }
            Message::BatchEdit(field, text) => self.edit_batch(field, text),
            Message::ApplyBatch => self.apply_batch_rename(context),
            Message::Audio(action) => self.control_audio(action, context),
            Message::AudioTick => {
                self.audio_ticking = false;
                if self.audio.state().path.is_some() {
                    self.tick_audio(context);
                }
            }
            Message::OpenOutside(path) => {
                self.audio.stop();
                open_outside(path, context);
            }
            Message::Sized(generation, next) => {
                if generation != self.sizes.generation {
                    return;
                }
                if let Some(((folder, bytes), sizes)) = next {
                    Arc::make_mut(&mut self.sizes.known).insert(folder, Some(bytes));
                    self.apply_folder_sizes();
                    self.resort();
                    tools::next_size(generation, sizes, context);
                }
            }
            Message::Watching(generation, watching) => {
                if generation == self.watch_generation
                    && let Some((watcher, changes)) = watching
                {
                    self.watch = Some(watcher);
                    tools::next_change(generation, changes, context);
                }
            }
            Message::Changed(generation, changes) => {
                if generation == self.watch_generation
                    && let Some(changes) = changes
                {
                    self.reload(context);
                    tools::next_change(generation, changes, context);
                }
            }
            Message::Suggestions(text, found) => {
                if text == self.address {
                    self.suggestions = found;
                }
            }
            Message::Ask(risk) => self.confirm = Some(Confirm::Setting(risk)),
            Message::Resized(size) => {
                if self.height != size.height || self.width != size.width {
                    self.height = size.height;
                    if self.store.get().remember_window {
                        let size = (size.width as u32, size.height as u32);
                        self.store.update(|s| s.window_size = Some(size));
                    }
                }
                if self.width != size.width {
                    self.width = size.width;
                    // The rows on screen are rebuilt with the new width.
                    self.revision += 1;
                }
            }
        }
    }
}
