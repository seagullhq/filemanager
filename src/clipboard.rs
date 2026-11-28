//! Files on the system clipboard, so that pasting works across applications.
//!
//! The system clipboard looks at the files, which can be slow on a network drive,
//! so a thread of its own talks to it and answers in the order of the requests.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use anyhow::{Context, Result};
use futures::channel::oneshot;

/// The files, and whether they were cut.
type Files = Option<(Vec<PathBuf>, bool)>;

enum Request {
    Write(Vec<PathBuf>, oneshot::Sender<Result<()>>),
    Read(Files, oneshot::Sender<Files>),
    Clear,
}

pub struct FileClipboard {
    /// `None` in tests, which must leave the user's clipboard alone.
    system: Option<mpsc::Sender<Request>>,
    /// What this application put there last.
    held: Files,
}

/// Opened on first use and kept, because some platforms serve it from this process.
fn connect(clipboard: &mut Option<arboard::Clipboard>) -> Result<&mut arboard::Clipboard> {
    if clipboard.is_none() {
        *clipboard = Some(arboard::Clipboard::new().context("Cannot open the clipboard")?);
    }
    Ok(clipboard.as_mut().expect("connected above"))
}

/// The files on the clipboard. Only this application knows about cutting: files
/// cut elsewhere are copied, which is the safe choice.
fn pasted(clipboard: &mut Option<arboard::Clipboard>, held: Files) -> Files {
    let paths = connect(clipboard).ok()?.get().file_list().ok()?;
    let resolve = |paths: &[PathBuf]| -> Vec<PathBuf> {
        paths
            .iter()
            .map(|path: &PathBuf| Path::canonicalize(path).unwrap_or_else(|_| path.clone()))
            .collect()
    };
    let cut = held.is_some_and(|(held, cut)| cut && resolve(&held) == resolve(&paths));
    (!paths.is_empty()).then_some((paths, cut))
}

fn serve(requests: mpsc::Receiver<Request>) {
    let mut clipboard = None;
    for request in requests {
        match request {
            Request::Write(paths, reply) => {
                let written = connect(&mut clipboard).and_then(|clipboard| {
                    clipboard
                        .set()
                        .file_list(&paths)
                        .context("Cannot copy to the clipboard")
                });
                reply.send(written).ok();
            }
            Request::Read(held, reply) => {
                reply.send(pasted(&mut clipboard, held)).ok();
            }
            Request::Clear => {
                if let Ok(clipboard) = connect(&mut clipboard) {
                    clipboard.clear().ok();
                }
            }
        }
    }
}

impl FileClipboard {
    pub fn system() -> Self {
        let (sender, requests) = mpsc::channel();
        std::thread::spawn(move || serve(requests));
        Self {
            system: Some(sender),
            held: None,
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub fn in_memory() -> Self {
        Self {
            system: None,
            held: None,
        }
    }

    /// The answer says whether the system clipboard took the files.
    pub fn write(&mut self, paths: Vec<PathBuf>, cut: bool) -> oneshot::Receiver<Result<()>> {
        let (reply, answer) = oneshot::channel();
        self.held = Some((paths.clone(), cut));
        match &self.system {
            Some(system) => {
                system.send(Request::Write(paths, reply)).ok();
            }
            None => {
                reply.send(Ok(())).ok();
            }
        }
        answer
    }

    /// The files to paste, and whether to move them.
    pub fn read(&self) -> oneshot::Receiver<Option<(Vec<PathBuf>, bool)>> {
        let (reply, answer) = oneshot::channel();
        match &self.system {
            Some(system) => {
                system.send(Request::Read(self.held.clone(), reply)).ok();
            }
            None => {
                reply.send(self.held.clone()).ok();
            }
        }
        answer
    }

    /// Forgets what was copied, after the system refused it.
    pub fn forget(&mut self) {
        self.held = None;
    }

    /// Forgets a cut after it was pasted, so that it is moved only once.
    pub fn finish_cut(&mut self) {
        self.held = None;
        if let Some(system) = &self.system {
            system.send(Request::Clear).ok();
        }
    }

    /// Whether `path` waits to be moved, to dim it in the list.
    pub fn is_cut(&self, path: &Path) -> bool {
        matches!(&self.held, Some((paths, true)) if paths.iter().any(|p| p == path))
    }
}
