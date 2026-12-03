//! File jobs: asking for them, queueing them and following their progress.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use windows_reactor::*;

use super::{ActiveJob, Confirm, FileManager, Message, Naming, PROGRESS_TICK, features};
use crate::fs;
use crate::ops::{Answer, Decision, Event, Job, JobId, Report};
use crate::settings::ConflictChoice;

/// Waits for the next event of the job queue off the UI thread.
pub(super) fn listen(
    mut events: UnboundedReceiver<Event>,
    context: &ComponentContext<FileManager>,
) {
    context.spawn_background(move |_| {
        let event = futures::executor::block_on(events.next());
        Message::Queue(event.map(|event| (event, events)))
    });
}

impl FileManager {
    pub(super) fn copy(&mut self, cut: bool, context: &ComponentContext<Self>) {
        let paths = self.selected();
        if !paths.is_empty() {
            let written = self.clipboard.write(paths, cut);
            context.spawn_background(move |_| {
                let result = futures::executor::block_on(written);
                Message::ClipboardWritten(match result {
                    Ok(Err(error)) => Some(format!("{error:#}")),
                    _ => None,
                })
            });
        }
    }

    pub(super) fn paste(&self, context: &ComponentContext<Self>) {
        let read = self.clipboard.read();
        context.spawn_background(move |_| {
            Message::Pasted(futures::executor::block_on(read).ok().flatten())
        });
    }

    pub(super) fn pasted(
        &mut self,
        files: Option<(Vec<PathBuf>, bool)>,
        context: &ComponentContext<Self>,
    ) {
        if let Some((sources, cut)) = files
            && !fs::is_home_page(&self.current)
        {
            let into = self.current.clone();
            if cut {
                self.clipboard.finish_cut();
                self.submit(Job::Move { sources, into }, context);
            } else {
                self.submit(Job::Copy { sources, into }, context);
            }
        }
    }

    pub(super) fn ask_trash(&mut self, context: &ComponentContext<Self>) {
        let paths = self.selected();
        if paths.is_empty() {
        } else if self.store.get().confirm_trash {
            self.confirm = Some(Confirm::Trash(paths));
        } else {
            self.submit(Job::Trash(paths), context);
        }
    }

    pub(super) fn dialog_closed(
        &mut self,
        result: ContentDialogResult,
        context: &ComponentContext<Self>,
    ) {
        self.answered += 1;
        if let Some(confirm) = self.confirm.take()
            // The first button, which has the keyboard, cancels.
            && result == ContentDialogResult::Secondary
        {
            match confirm {
                Confirm::Trash(paths) => self.submit(Job::Trash(paths), context),
                Confirm::Delete(paths) => self.submit(Job::Delete(paths), context),
                Confirm::Secure(paths) => self.run_secure_delete(paths, context),
                Confirm::Recycle => self.restore_matching(context),
                Confirm::SavedSearch => {
                    let name = self.search_name.clone();
                    self.start_saved_search(&name, context);
                }
                Confirm::Remote => {
                    if self.remote.is_some() {
                        let name = self.remote_name.clone();
                        self.remote_run(context, move |b, _, _| {
                            b.open(&name).map(|()| String::new())
                        });
                    } else {
                        self.connect_remote(context);
                    }
                }
                Confirm::Library(path) => self.save_library(&path),
                Confirm::Panel(panel) => {
                    if let Some((_, action)) = panel.action {
                        self.answer_panel(action, context);
                    }
                }
                Confirm::Setting(risk) => {
                    self.handle(Message::Change(Box::new(risk.apply)), context);
                }
            }
        }
    }

    pub(super) fn confirm_name(&mut self, context: &ComponentContext<Self>) {
        let Some((naming, name)) = self.naming.clone() else {
            return;
        };
        let parent = self.current.clone();
        let job = match naming {
            Naming::Select => return self.select_matching(&name),
            Naming::Folder => Job::NewFolder { parent, name },
            Naming::File => Job::NewFile { parent, name },
            Naming::Rename(path) => {
                if path.file_name() == Some(name.as_ref()) {
                    self.naming = None;
                    return;
                }
                // Changing the extension asks for a second confirmation.
                let folder = self.entries.iter().any(|e| e.path == path && e.is_dir);
                if self.store.get().warn_extension_change
                    && !folder
                    && path.extension().is_some()
                    && path.extension() != Path::new(&name).extension()
                    && self.warned.as_ref() != Some(&name)
                {
                    self.error = Some(format!(
                        "The extension changes. Confirm again to rename to \"{name}\""
                    ));
                    self.warned = Some(name);
                    return;
                }
                Job::Rename { path, name }
            }
        };
        self.naming = None;
        self.warned = None;
        self.submit(job, context);
    }

    pub(super) fn submit(&mut self, job: Job, context: &ComponentContext<Self>) {
        self.error = None;
        let label = job.label();
        let ops = features::elevated_ops(&job);
        let (id, control) = self.queue.submit(job);
        if let Some(ops) = ops {
            self.elevated.insert(id, ops);
        }
        self.jobs.push(ActiveJob { id, label, control });
        self.tick(context);
    }

    /// Redraws the progress while there are jobs.
    pub(super) fn tick(&mut self, context: &ComponentContext<Self>) {
        if !self.ticking && !self.jobs.is_empty() {
            self.ticking = true;
            context.spawn_background(|_| {
                std::thread::sleep(PROGRESS_TICK);
                Message::Tick
            });
        }
    }

    pub(super) fn queue_event(&mut self, event: Event, context: &ComponentContext<Self>) {
        match event {
            Event::Conflict { conflict, reply } => {
                let automatic = match self.store.get().conflict_choice {
                    ConflictChoice::Ask => None,
                    ConflictChoice::KeepBoth => Some(Decision::KeepBoth),
                    ConflictChoice::Skip => Some(Decision::Skip),
                };
                if let Some(decision) = automatic {
                    reply
                        .send(Some(Answer {
                            decision,
                            apply_to_all: true,
                        }))
                        .ok();
                } else {
                    self.conflict = Some((conflict.target.path.display().to_string(), reply));
                }
            }
            Event::Finished {
                id,
                report,
                can_undo,
                can_redo,
            } => {
                self.can_undo = can_undo;
                self.can_redo = can_redo;
                self.finish(id, report, context);
            }
        }
    }

    fn finish(&mut self, id: JobId, report: Report, context: &ComponentContext<Self>) {
        self.jobs.retain(|job| job.id != id);
        let ops = self.elevated.remove(&id);
        let denied = features::access_denied(&report.errors);
        // Select what the job produced, if it is on screen.
        let here: Vec<_> = report
            .results
            .into_iter()
            .filter(|path| path.parent() == Some(self.current.as_path()))
            .collect();
        if !here.is_empty() {
            Arc::make_mut(&mut self.selection).set(here);
        }
        if let Some(first) = report.errors.first() {
            let more = match report.errors.len() - 1 {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            self.error = Some(format!("{first}{more}"));
        }
        if let Some(ops) = ops
            && denied
        {
            self.confirm = Some(Confirm::Panel(features::Panel {
                title: "Access denied".into(),
                body: "Retry this operation as administrator?".into(),
                styled: None,
                image: None,
                action: Some(("Retry as administrator", features::Action::Elevate(ops))),
            }));
        }
        self.reload(context);
    }

    pub(super) fn answer(&mut self, decision: Option<Decision>) {
        if let Some((_, reply)) = self.conflict.take() {
            reply
                .send(decision.map(|decision| Answer {
                    decision,
                    apply_to_all: false,
                }))
                .ok();
        }
    }
}
