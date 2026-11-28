//! Runs jobs one after another on a worker thread, which also owns the undo journal.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use super::archive::{compress, extract};
use super::batch::rename_all;
use super::transfer::{Kind, Transfer, remove_tree};
use super::{Answer, Conflict, Control, Report, create_file, create_folder, rename};
use crate::undo::{Journal, Step, Trash};

pub type JobId = u64;

#[derive(Debug)]
pub enum Job {
    Copy {
        sources: Vec<PathBuf>,
        into: PathBuf,
    },
    Move {
        sources: Vec<PathBuf>,
        into: PathBuf,
    },
    Trash(Vec<PathBuf>),
    /// Permanent, so it cannot be undone.
    Delete(Vec<PathBuf>),
    Rename {
        path: PathBuf,
        name: String,
    },
    /// Renames each item to its new name, all or none.
    RenameMany(Vec<(PathBuf, String)>),
    NewFolder {
        parent: PathBuf,
        name: String,
    },
    NewFile {
        parent: PathBuf,
        name: String,
    },
    /// Creates a zip of the sources.
    Compress {
        sources: Vec<PathBuf>,
        into: PathBuf,
    },
    /// Extracts archives, each into a new folder.
    Extract {
        archives: Vec<PathBuf>,
        into: PathBuf,
    },
    Undo,
    Redo,
}

impl Job {
    pub fn label(&self) -> &'static str {
        match self {
            Job::Copy { .. } => "Copying",
            Job::Move { .. } => "Moving",
            Job::Trash(_) => "Moving to trash",
            Job::Delete(_) => "Deleting",
            Job::Rename { .. } | Job::RenameMany(_) => "Renaming",
            Job::NewFolder { .. } => "Creating folder",
            Job::NewFile { .. } => "Creating file",
            Job::Compress { .. } => "Compressing",
            Job::Extract { .. } => "Extracting",
            Job::Undo => "Undoing",
            Job::Redo => "Redoing",
        }
    }
}

pub enum Event {
    /// The job waits until `reply` receives an answer. `None` cancels it.
    Conflict {
        conflict: Conflict,
        reply: mpsc::Sender<Option<Answer>>,
    },
    Finished {
        id: JobId,
        report: Report,
        can_undo: bool,
        can_redo: bool,
    },
}

pub struct Queue {
    jobs: mpsc::Sender<(JobId, Job, Arc<Control>)>,
    next_id: JobId,
}

impl Queue {
    pub fn new(trash: Box<dyn Trash>) -> (Self, UnboundedReceiver<Event>) {
        let (jobs, incoming) = mpsc::channel::<(JobId, Job, Arc<Control>)>();
        let (events, outgoing) = unbounded();
        // The thread ends when the queue is dropped.
        thread::spawn(move || {
            let mut journal = Journal::default();
            for (id, job, control) in incoming {
                // A panic must not end the worker, or every later job would fail.
                let report = catch_unwind(AssertUnwindSafe(|| {
                    run(job, &control, trash.as_ref(), &mut journal, &events)
                }))
                .unwrap_or_else(|_| Report {
                    errors: vec!["The operation stopped because of an internal error".into()],
                    ..Default::default()
                });
                events
                    .unbounded_send(Event::Finished {
                        id,
                        report,
                        can_undo: journal.can_undo(),
                        can_redo: journal.can_redo(),
                    })
                    .ok();
            }
        });
        (Self { jobs, next_id: 0 }, outgoing)
    }

    pub fn submit(&mut self, job: Job) -> (JobId, Arc<Control>) {
        self.next_id += 1;
        let control = Arc::new(Control::default());
        self.jobs
            .send((self.next_id, job, control.clone()))
            .expect("the worker thread runs as long as the queue");
        (self.next_id, control)
    }
}

fn run(
    job: Job,
    control: &Control,
    trash: &dyn Trash,
    journal: &mut Journal,
    events: &UnboundedSender<Event>,
) -> Report {
    let mut report = Report::default();
    if control.is_cancelled() {
        report.cancelled = true;
        return report;
    }
    let mut resolve = |conflict: &Conflict| {
        let (reply, answer) = mpsc::channel();
        events
            .unbounded_send(Event::Conflict {
                conflict: conflict.clone(),
                reply,
            })
            .ok()?;
        answer.recv().ok().flatten()
    };
    match job {
        Job::Copy { sources, into } => {
            report = Transfer {
                kind: Kind::Copy,
                control,
                trash,
                resolve: &mut resolve,
            }
            .run(&sources, &into);
        }
        Job::Move { sources, into } => {
            report = Transfer {
                kind: Kind::Move,
                control,
                trash,
                resolve: &mut resolve,
            }
            .run(&sources, &into);
        }
        Job::Trash(paths) => {
            for path in paths {
                let result = control.checkpoint().and_then(|()| {
                    if let Some(token) = trash.put(&path)? {
                        report.steps.push(Step::Trashed(token));
                    }
                    Ok(())
                });
                if !report.record(&path, result) {
                    break;
                }
            }
        }
        Job::Delete(paths) => {
            for path in paths {
                let result = remove_tree(&path, control);
                if !report.record(&path, result) {
                    break;
                }
            }
        }
        Job::Rename { path, name } => {
            let result = rename(&path, &name).map(|target| {
                report.results.push(target.clone());
                report.steps.push(Step::Moved {
                    from: path.clone(),
                    to: target,
                });
            });
            report.record(&path, result);
        }
        Job::RenameMany(renames) => match rename_all(&renames, control, &mut report.steps) {
            Ok(results) => report.results = results,
            Err(error) => {
                let first = renames.first().map(|(path, _)| path.clone());
                report.record(&first.unwrap_or_default(), Err(error));
            }
        },
        Job::NewFolder { parent, name } => {
            let result = create_folder(&parent, &name).map(|path| created(&mut report, path));
            report.record(&parent, result);
        }
        Job::NewFile { parent, name } => {
            let result = create_file(&parent, &name).map(|path| created(&mut report, path));
            report.record(&parent, result);
        }
        Job::Compress { sources, into } => {
            let result = compress(&sources, &into, control).map(|path| created(&mut report, path));
            report.record(&into, result);
        }
        Job::Extract { archives, into } => {
            for archive in archives {
                let result =
                    extract(&archive, &into, control).map(|path| created(&mut report, path));
                if !report.record(&archive, result) {
                    break;
                }
            }
        }
        // These move entries between the journal stacks and record nothing new.
        Job::Undo => return journal.undo(trash, control),
        Job::Redo => return journal.redo(trash, control),
    }
    journal.record(std::mem::take(&mut report.steps));
    report
}

fn created(report: &mut Report, path: PathBuf) {
    report.results.push(path.clone());
    report.steps.push(Step::created(path));
}
