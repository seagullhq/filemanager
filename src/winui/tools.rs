//! Batch rename, folder sizes, automatic refresh, address suggestions and the
//! audio player.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use windows_reactor::*;

use super::theme::brush;
use super::view::{Context, button, ghost};
use super::{FileManager, Message, icons};
use crate::details;
use crate::fs;
use crate::ops::{Job, RenameRow, RenameRule, plan_renames};

/// The rows of the rename preview shown at once.
const PREVIEW: usize = 8;
const SKIP: Duration = Duration::from_secs(10);
const VOLUME_STEP: u32 = 10;
const AUDIO_TICK: Duration = Duration::from_millis(250);
/// Changes this close together cause one reload.
const SETTLE: Duration = Duration::from_millis(300);

pub struct Batch {
    /// Paths and whether they are folders, in the displayed order.
    items: Vec<(PathBuf, bool)>,
    pattern: String,
    find: String,
    replace: String,
}

#[derive(Clone, Copy)]
pub enum BatchField {
    Pattern,
    Find,
    Replace,
}

#[derive(Clone, Copy)]
pub enum AudioAction {
    Toggle,
    Back,
    Forward,
    Quieter,
    Louder,
    Stop,
}

/// Dropping this cancels the counting.
#[derive(Default)]
pub struct Sizes {
    pub known: HashMap<PathBuf, Option<u64>>,
    pub generation: u64,
    cancelled: Arc<AtomicBool>,
}

impl Sizes {
    pub fn forget(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancelled = Arc::default();
        self.known.clear();
        self.generation += 1;
    }
}

impl Drop for Sizes {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub type Changes = Receiver<()>;
pub type Counted = Receiver<(PathBuf, u64)>;

fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Waits for the next counted folder off the UI thread.
pub fn next_size(generation: u64, sizes: Counted, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| {
        let size = sizes.recv().ok();
        Message::Sized(generation, size.map(|size| (size, sizes)))
    });
}

/// Waits for the next change of the watched folder off the UI thread.
pub fn next_change(generation: u64, changes: Changes, context: &ComponentContext<FileManager>) {
    context.spawn_background(move |_| {
        // Ends when the watcher is dropped.
        if changes.recv().is_err() {
            return Message::Changed(generation, None);
        }
        std::thread::sleep(SETTLE);
        while changes.try_recv().is_ok() {}
        Message::Changed(generation, Some(changes))
    });
}

impl FileManager {
    /// Watches the shown folder; dropping the earlier watcher stops it.
    pub(super) fn watch_current(&mut self, context: &ComponentContext<Self>) {
        self.watch = None;
        self.watch_generation += 1;
        if fs::is_home_page(&self.current) || !self.store.get().auto_refresh {
            return;
        }
        let generation = self.watch_generation;
        let folder = self.current.clone();
        // Off the UI thread: an unreachable network folder answers slowly.
        context.spawn_background(move |_| {
            let (sender, changes) = channel();
            let watcher =
                notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                    // Reading a folder produces access events; reacting to them would loop.
                    if event.is_ok_and(|event| !matches!(event.kind, EventKind::Access(_))) {
                        sender.send(()).ok();
                    }
                })
                .and_then(|mut watcher: RecommendedWatcher| {
                    watcher.watch(&folder, RecursiveMode::NonRecursive)?;
                    Ok(watcher)
                });
            // Some folders cannot be watched. Refresh still works for those.
            Message::Watching(generation, watcher.ok().map(|w| (w, changes)))
        });
    }

    /// Counts every listed folder, one after another. Links are not followed.
    pub(super) fn compute_folder_sizes(&mut self, context: &ComponentContext<Self>) {
        let folders: Vec<_> = self
            .visible
            .iter()
            .map(|&index| &self.entries[index])
            .filter(|entry| entry.is_dir && !entry.is_link)
            .map(|entry| entry.path.clone())
            .collect();
        self.sizes.forget();
        if folders.is_empty() || fs::is_home_page(&self.current) {
            return;
        }
        self.sizes
            .known
            .extend(folders.iter().map(|path| (path.clone(), None)));
        let (sender, counted) = channel();
        let cancelled = self.sizes.cancelled.clone();
        // A thread of its own, because large folders take long.
        std::thread::spawn(move || {
            for folder in folders {
                let Some((bytes, _)) = details::folder_size(&folder, &cancelled) else {
                    return;
                };
                if sender.send((folder, bytes)).is_err() {
                    return;
                }
            }
        });
        next_size(self.sizes.generation, counted, context);
        self.revision += 1;
    }

    /// Gives the known sizes to the entries, so that sorting by size uses them.
    pub(super) fn apply_folder_sizes(&mut self) {
        if self.sizes.known.is_empty() {
            return;
        }
        for entry in Arc::make_mut(&mut self.entries) {
            if entry.is_dir
                && let Some(Some(bytes)) = self.sizes.known.get(&entry.path)
            {
                entry.size = *bytes;
            }
        }
    }

    /// Reads the folders that match the typed address off the UI thread.
    pub(super) fn update_suggestions(&mut self, context: &ComponentContext<Self>) {
        self.suggestions.clear();
        if !self.path_editing {
            return;
        }
        let text = self.address.clone();
        let limit = self.store.get().address_suggestions.min(50);
        if limit == 0 {
            return;
        }
        context.spawn_background(move |_| {
            let found = fs::complete_path(&text, limit);
            Message::Suggestions(text, found)
        });
    }

    /// Fills in the first suggestion.
    pub(super) fn complete_path(&mut self, context: &ComponentContext<Self>) {
        if !self.path_editing {
            return;
        }
        if let Some(path) = self.suggestions.first() {
            self.address = format!("{}{}", path.display(), std::path::MAIN_SEPARATOR);
            self.update_suggestions(context);
        }
        self.focus_later(context);
    }

    pub(super) fn suggestion_bar(&self, context: &Context) -> View {
        if !self.path_editing || self.suggestions.is_empty() {
            return View::empty();
        }
        let palette = self.palette();
        let items = self.suggestions.iter().map(|path| {
            let label = path.file_name().unwrap_or_default().to_string_lossy();
            let target = path.clone();
            KeyedView::new(
                path.display().to_string(),
                ghost(&palette)
                    .on_click(context.callback(move |()| Message::Go(target.clone())))
                    .content(label.into_owned()),
            )
        });
        ScrollViewer::new()
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(4.0)
                    .margin(Thickness::xy(8.0, 4.0))
                    .keyed_children(items),
            )
    }

    pub(super) fn start_batch_rename(&mut self, context: &ComponentContext<Self>) {
        let selected = self.selected();
        let items = selected
            .into_iter()
            .map(|path| {
                let folder = self.entries.iter().any(|e| e.path == path && e.is_dir);
                (path, folder)
            })
            .collect();
        self.naming = None;
        self.error = None;
        self.batch = Some(Batch {
            items,
            pattern: "{name}".into(),
            find: String::new(),
            replace: String::new(),
        });
        self.focus_later(context);
    }

    pub(super) fn edit_batch(&mut self, field: BatchField, text: String) {
        if let Some(batch) = &mut self.batch {
            match field {
                BatchField::Pattern => batch.pattern = text,
                BatchField::Find => batch.find = text,
                BatchField::Replace => batch.replace = text,
            }
        }
    }

    fn batch_plan(&self) -> Vec<RenameRow> {
        let Some(batch) = &self.batch else {
            return Vec::new();
        };
        let rule = RenameRule {
            pattern: batch.pattern.clone(),
            find: batch.find.clone(),
            replace: batch.replace.clone(),
        };
        let listed: Vec<_> = self.entries.iter().map(|e| e.path.clone()).collect();
        plan_renames(&batch.items, &rule, &listed)
    }

    pub(super) fn apply_batch_rename(&mut self, context: &ComponentContext<Self>) {
        let rows = self.batch_plan();
        if rows.iter().any(|row| row.problem.is_some()) {
            self.error = Some("Some names cannot be used".into());
            return;
        }
        let renames: Vec<_> = rows
            .into_iter()
            .filter(|row| row.path.file_name() != Some(row.name.as_ref()))
            .map(|row| (row.path, row.name))
            .collect();
        self.batch = None;
        if !renames.is_empty() {
            self.submit(Job::RenameMany(renames), context);
        }
    }

    /// The panel that renames many items by a rule, with a preview.
    pub(super) fn batch_bar(&self, context: &Context) -> View {
        let Some(batch) = &self.batch else {
            return View::empty();
        };
        let palette = self.palette();
        let mut rows = self.batch_plan();
        let count = rows.len();
        let broken = rows.iter().filter(|row| row.problem.is_some()).count();
        // Problems first, so that they are seen.
        rows.sort_by_key(|row| row.problem.is_none());
        let field = |label: &str, text: &str, kind: BatchField| {
            let input = TextBox::new()
                .width(180.0)
                .text(text.to_string())
                .on_text_changed(context.callback(move |text| Message::BatchEdit(kind, text)));
            let input = match kind {
                BatchField::Pattern => input.element_ref(&self.batch_field),
                _ => input,
            };
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children((
                    TextBlock::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .text(label),
                    input,
                ))
        };
        let fields = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(12.0)
            .children((
                field("Name", &batch.pattern, BatchField::Pattern),
                field("Find", &batch.find, BatchField::Find),
                field("Replace", &batch.replace, BatchField::Replace),
            ));
        let preview = rows
            .into_iter()
            .take(PREVIEW)
            .enumerate()
            .map(|(index, row)| {
                let old = row.path.file_name().unwrap_or_default().to_string_lossy();
                let (text, color) = match row.problem {
                    Some(problem) => (format!("{old}  →  {}: {problem}", row.name), palette.red),
                    None => (format!("{old}  →  {}", row.name), palette.muted),
                };
                KeyedView::new(
                    index,
                    TextBlock::new()
                        .font_size(12.0)
                        .foreground(brush(color))
                        .text(text),
                )
            });
        let summary = if broken > 0 {
            format!("{broken} of {count} names cannot be used.")
        } else {
            format!("Rename {count} items. Extensions are kept.")
        };
        StackPanel::new()
            .spacing(6.0)
            .margin(Thickness::xy(12.0, 8.0))
            .children((
                fields,
                StackPanel::new().keyed_children(preview),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        TextBlock::new()
                            .vertical_alignment(VerticalAlignment::Center)
                            .text(summary),
                        button(context, "Rename all", broken == 0, || Message::ApplyBatch),
                        button(context, "Cancel", true, || Message::CancelName),
                    )),
            ))
    }

    pub(super) fn play_audio(&mut self, path: PathBuf, context: &ComponentContext<Self>) {
        self.audio.set_volume(self.store.get().audio_volume);
        self.audio.play(path);
        self.tick_audio(context);
    }

    /// Redraws the position for as long as something is loaded.
    pub(super) fn tick_audio(&mut self, context: &ComponentContext<Self>) {
        if !self.audio_ticking {
            self.audio_ticking = true;
            context.spawn_background(|_| {
                std::thread::sleep(AUDIO_TICK);
                Message::AudioTick
            });
        }
    }

    pub(super) fn control_audio(&mut self, action: AudioAction, context: &ComponentContext<Self>) {
        let volume = self.store.get().audio_volume;
        let new = match action {
            AudioAction::Toggle => return self.audio.toggle_pause(),
            AudioAction::Back => return self.audio.skip(SKIP, false),
            AudioAction::Forward => return self.audio.skip(SKIP, true),
            AudioAction::Stop => return self.audio.stop(),
            AudioAction::Quieter => volume.saturating_sub(VOLUME_STEP),
            AudioAction::Louder => (volume + VOLUME_STEP).min(100),
        };
        self.audio.set_volume(new);
        self.handle(
            Message::Change(Box::new(move |s| s.audio_volume = new)),
            context,
        );
    }

    /// The bar that controls the audio file being played.
    pub(super) fn player(&self, context: &Context) -> View {
        let state = self.audio.state();
        let Some(path) = state.path else {
            return View::empty();
        };
        let palette = self.palette();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let control = |label: &str, action: AudioAction| {
            ghost(&palette)
                .on_click(context.callback(move |()| Message::Audio(action)))
                .content(label)
        };
        let status: View = match &state.error {
            // A file that cannot play here may still play elsewhere.
            Some(error) => {
                let external = path.clone();
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        TextBlock::new()
                            .vertical_alignment(VerticalAlignment::Center)
                            .foreground(brush(palette.red))
                            .text(error.to_string()),
                        button(context, "Open with the default app", true, move || {
                            Message::OpenOutside(external.clone())
                        }),
                    ))
            }
            None => {
                let time = match state.duration {
                    Some(duration) => {
                        format!("{} / {}", clock(state.position), clock(duration))
                    }
                    None => clock(state.position),
                };
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(4.0)
                    .children((
                        control("−10 s", AudioAction::Back),
                        control(
                            if state.paused { "Play" } else { "Pause" },
                            AudioAction::Toggle,
                        ),
                        control("+10 s", AudioAction::Forward),
                        TextBlock::new()
                            .vertical_alignment(VerticalAlignment::Center)
                            .margin(Thickness::xy(8.0, 0.0))
                            .text(time),
                        control("−", AudioAction::Quieter),
                        TextBlock::new()
                            .vertical_alignment(VerticalAlignment::Center)
                            .text(format!("Volume {}%", self.store.get().audio_volume)),
                        control("+", AudioAction::Louder),
                    ))
            }
        };
        Border::new()
            .padding(Thickness::xy(12.0, 4.0))
            .background(brush(palette.secondary))
            .border_brush(brush(palette.border))
            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        icons::show(icons::MUSIC, palette.accent, 16.0),
                        TextBlock::new()
                            .width(220.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .max_lines(1)
                            .text_trimming(TextTrimming::CharacterEllipsis)
                            .text(name.into_owned()),
                        status,
                        control("Stop", AudioAction::Stop),
                    )),
            )
    }

    /// Whether a double click on `path` plays it in this window.
    pub(super) fn plays_here(&self, path: &Path) -> bool {
        self.store.get().play_audio && crate::audio::can_play(path)
    }
}
