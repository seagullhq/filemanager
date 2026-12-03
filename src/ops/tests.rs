//! Integration tests: jobs run through the real queue, against real folders.

use std::fs;
use std::path::{Path, PathBuf};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::executor::block_on;

use super::*;
use crate::undo::testing::FolderTrash;

/// A fresh folder with its own queue and trash, removed when the test ends.
struct Sandbox {
    root: PathBuf,
    queue: Queue,
    events: UnboundedReceiver<Event>,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("filemanager-ops-{}-{name}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let (queue, events) = Queue::new(Box::new(FolderTrash::new(root.join("trash"))));
        Self {
            root,
            queue,
            events,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap()
    }

    /// Runs a job and answers every conflict with `answer`.
    fn run_answering(&mut self, job: Job, answer: Option<Answer>) -> (Report, usize) {
        self.queue.submit(job);
        let mut conflicts = 0;
        loop {
            match block_on(self.events.next()).expect("worker alive") {
                Event::Conflict { reply, .. } => {
                    conflicts += 1;
                    reply.send(answer).unwrap();
                }
                Event::Finished { report, .. } => return (report, conflicts),
            }
        }
    }

    fn run(&mut self, job: Job) -> Report {
        let (report, conflicts) = self.run_answering(job, None);
        assert_eq!(conflicts, 0, "unexpected conflict");
        report
    }

    fn ok(&mut self, job: Job) -> Report {
        let report = self.run(job);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        report
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

fn copy(source: &Path, into: &Path) -> Job {
    Job::Copy {
        sources: vec![source.into()],
        into: into.into(),
    }
}

fn answer(decision: Decision, apply_to_all: bool) -> Option<Answer> {
    Some(Answer {
        decision,
        apply_to_all,
    })
}

/// Two source files whose names are taken in the destination.
fn conflicting(sandbox: &Sandbox) -> (Vec<PathBuf>, PathBuf) {
    let sources = vec![
        sandbox.write("src/a.txt", "new a"),
        sandbox.write("src/b.txt", "new b"),
    ];
    sandbox.write("dst/a.txt", "old a");
    sandbox.write("dst/b.txt", "old b");
    (sources, sandbox.path("dst"))
}

#[test]
fn copy_into_the_same_folder_keeps_both() {
    let mut sandbox = Sandbox::new("same");
    let file = sandbox.write("a.txt", "a");
    let root = sandbox.root.clone();
    sandbox.ok(copy(&file, &root));
    sandbox.ok(copy(&file, &root));
    assert_eq!(sandbox.read("a - Copy.txt"), "a");
    assert_eq!(sandbox.read("a - Copy (2).txt"), "a");
}

#[test]
fn copy_undo_and_redo() {
    let mut sandbox = Sandbox::new("copy");
    sandbox.write("src/inner/a.txt", "a");
    fs::create_dir(sandbox.path("dst")).unwrap();
    let report = sandbox.ok(copy(&sandbox.path("src"), &sandbox.path("dst")));
    assert_eq!(report.results, [sandbox.path("dst/src")]);
    assert_eq!(sandbox.read("dst/src/inner/a.txt"), "a");

    sandbox.ok(Job::Undo);
    assert!(!sandbox.path("dst/src").exists());
    assert!(sandbox.path("src/inner/a.txt").exists());
    sandbox.ok(Job::Redo);
    assert_eq!(sandbox.read("dst/src/inner/a.txt"), "a");
    sandbox.ok(Job::Undo);
    assert!(!sandbox.path("dst/src").exists());
}

#[test]
fn move_undo_and_redo() {
    let mut sandbox = Sandbox::new("move");
    let file = sandbox.write("a.txt", "a");
    fs::create_dir(sandbox.path("dst")).unwrap();
    sandbox.ok(Job::Move {
        sources: vec![file.clone()],
        into: sandbox.path("dst"),
    });
    assert!(!file.exists());
    sandbox.ok(Job::Undo);
    assert_eq!(sandbox.read("a.txt"), "a");
    sandbox.ok(Job::Redo);
    assert_eq!(sandbox.read("dst/a.txt"), "a");
}

#[test]
fn trash_create_and_rename_can_be_undone() {
    let mut sandbox = Sandbox::new("undo");
    let root = sandbox.root.clone();
    sandbox.ok(Job::NewFolder {
        parent: root.clone(),
        name: "folder".into(),
    });
    sandbox.ok(Job::NewFile {
        parent: root,
        name: "file".into(),
    });
    sandbox.ok(Job::Rename {
        path: sandbox.path("file"),
        name: "renamed".into(),
    });
    sandbox.ok(Job::Trash(vec![
        sandbox.path("folder"),
        sandbox.path("renamed"),
    ]));
    assert!(!sandbox.path("folder").exists());

    sandbox.ok(Job::Undo);
    assert!(sandbox.path("folder").exists() && sandbox.path("renamed").exists());
    sandbox.ok(Job::Undo);
    assert!(sandbox.path("file").exists());
    sandbox.ok(Job::Undo);
    sandbox.ok(Job::Undo);
    assert!(!sandbox.path("folder").exists() && !sandbox.path("file").exists());
    for _ in 0..4 {
        sandbox.ok(Job::Redo);
    }
    assert!(!sandbox.path("folder").exists() && !sandbox.path("renamed").exists());
}

#[test]
fn replace_keeps_the_old_item_for_undo() {
    let mut sandbox = Sandbox::new("replace");
    let (sources, into) = conflicting(&sandbox);
    let job = Job::Copy { sources, into };
    let (report, conflicts) = sandbox.run_answering(job, answer(Decision::Replace, true));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(conflicts, 1, "apply to all asks once");
    assert_eq!(sandbox.read("dst/a.txt"), "new a");
    assert_eq!(sandbox.read("dst/b.txt"), "new b");

    sandbox.ok(Job::Undo);
    assert_eq!(sandbox.read("dst/a.txt"), "old a");
    assert_eq!(sandbox.read("dst/b.txt"), "old b");
    sandbox.ok(Job::Redo);
    assert_eq!(sandbox.read("dst/a.txt"), "new a");
}

#[test]
fn replacing_move_can_be_undone() {
    let mut sandbox = Sandbox::new("replace-move");
    let (sources, into) = conflicting(&sandbox);
    sandbox.run_answering(Job::Move { sources, into }, answer(Decision::Replace, true));
    assert!(!sandbox.path("src/a.txt").exists());
    sandbox.ok(Job::Undo);
    assert_eq!(sandbox.read("src/a.txt"), "new a");
    assert_eq!(sandbox.read("dst/a.txt"), "old a");
}

#[test]
fn skip_keep_both_and_cancel() {
    let mut sandbox = Sandbox::new("decisions");
    let (sources, into) = conflicting(&sandbox);
    let job = |sources: &Vec<PathBuf>| Job::Copy {
        sources: sources.clone(),
        into: into.clone(),
    };

    let (_, conflicts) = sandbox.run_answering(job(&sources), answer(Decision::Skip, false));
    assert_eq!(conflicts, 2);
    assert_eq!(sandbox.read("dst/a.txt"), "old a");

    sandbox.run_answering(job(&sources), answer(Decision::KeepBoth, true));
    assert_eq!(sandbox.read("dst/a - Copy.txt"), "new a");
    assert_eq!(sandbox.read("dst/a.txt"), "old a");

    let (report, conflicts) = sandbox.run_answering(job(&sources), None);
    assert!(report.cancelled);
    assert_eq!(conflicts, 1);
    assert_eq!(sandbox.read("dst/b.txt"), "old b");
}

#[test]
fn a_folder_cannot_go_inside_itself_or_replace_its_parent() {
    let mut sandbox = Sandbox::new("self");
    sandbox.write("a/a/file", "x");
    let report = sandbox.run(copy(&sandbox.path("a"), &sandbox.path("a/a")));
    assert_eq!(report.errors.len(), 1);

    let job = Job::Move {
        sources: vec![sandbox.path("a/a")],
        into: sandbox.root.clone(),
    };
    let (report, _) = sandbox.run_answering(job, answer(Decision::Replace, false));
    assert_eq!(report.errors.len(), 1);
    assert_eq!(sandbox.read("a/a/file"), "x");
}

#[test]
fn permanent_delete_is_not_undoable() {
    let mut sandbox = Sandbox::new("delete");
    sandbox.write("folder/inner/a", "a");
    sandbox.ok(Job::Delete(vec![sandbox.path("folder")]));
    assert!(!sandbox.path("folder").exists());
    sandbox.ok(Job::Undo);
    assert!(!sandbox.path("folder").exists());
}

#[test]
fn undo_never_overwrites() {
    let mut sandbox = Sandbox::new("blocked");
    let file = sandbox.write("a", "moved");
    fs::create_dir(sandbox.path("dst")).unwrap();
    sandbox.ok(Job::Move {
        sources: vec![file],
        into: sandbox.path("dst"),
    });
    sandbox.write("a", "newcomer");
    let report = sandbox.run(Job::Undo);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(sandbox.read("a"), "newcomer");
    // The entry is kept and works once the name is free.
    fs::remove_file(sandbox.path("a")).unwrap();
    sandbox.ok(Job::Undo);
    assert_eq!(sandbox.read("a"), "moved");
}

#[test]
fn cancelled_and_paused_copies() {
    let sandbox = Sandbox::new("cancel");
    let file = sandbox.write("a", "a");
    let control = Control::default();
    control.cancel();
    assert!(transfer::copy_any(&file, &sandbox.path("b"), &control).is_err());
    assert!(!sandbox.path("b").exists());

    let control = std::sync::Arc::new(Control::default());
    control.set_paused(true);
    let waiting = std::thread::spawn({
        let control = control.clone();
        let target = sandbox.path("c");
        move || transfer::copy_any(&file, &target, &control)
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!waiting.is_finished() && !sandbox.path("c").exists());
    control.set_paused(false);
    waiting.join().unwrap().unwrap();
    assert_eq!(sandbox.read("c"), "a");
}

/// Creating links needs extra rights on Windows; the test is skipped without them.
fn link_folder(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_dir(target, link);
    if let Err(error) = &result {
        eprintln!("skipped, links are not available: {error}");
    }
    result.is_ok()
}

#[test]
fn links_are_not_followed() {
    let mut sandbox = Sandbox::new("links");
    sandbox.write("outside/keep", "keep");
    sandbox.write("folder/a", "a");
    if !link_folder(&sandbox.path("outside"), &sandbox.path("folder/link")) {
        return;
    }
    fs::create_dir(sandbox.path("dst")).unwrap();
    sandbox.ok(copy(&sandbox.path("folder"), &sandbox.path("dst")));
    let copied = sandbox.path("dst/folder/link").symlink_metadata().unwrap();
    assert!(copied.is_symlink());

    sandbox.ok(Job::Delete(vec![
        sandbox.path("folder"),
        sandbox.path("dst/folder"),
    ]));
    assert_eq!(sandbox.read("outside/keep"), "keep");
}

/// Junctions need no special rights, so this always runs on Windows.
#[cfg(windows)]
#[test]
fn delete_does_not_follow_junctions() {
    let mut sandbox = Sandbox::new("junction");
    sandbox.write("outside/keep", "keep");
    fs::create_dir(sandbox.path("folder")).unwrap();
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(sandbox.path("folder").join("junction"))
        .arg(sandbox.path("outside"))
        .output()
        .unwrap()
        .status;
    assert!(status.success());
    sandbox.ok(Job::Delete(vec![sandbox.path("folder")]));
    assert!(!sandbox.path("folder").exists());
    assert_eq!(sandbox.read("outside/keep"), "keep");
}

#[test]
fn compress_and_extract_with_undo() {
    let mut sandbox = Sandbox::new("zip");
    sandbox.write("data/inner/a.txt", "alpha");
    fs::create_dir(sandbox.path("data/empty")).unwrap();
    let root = sandbox.root.clone();
    let job = || Job::Compress {
        sources: vec![root.join("data")],
        into: root.clone(),
    };
    sandbox.ok(job());
    sandbox.ok(job());
    assert!(sandbox.path("data (2).zip").is_file());

    fs::create_dir(sandbox.path("out")).unwrap();
    let extract = Job::Extract {
        archives: vec![sandbox.path("data.zip")],
        into: sandbox.path("out"),
    };
    sandbox.ok(extract);
    assert_eq!(sandbox.read("out/data/data/inner/a.txt"), "alpha");
    assert!(sandbox.path("out/data/data/empty").is_dir());
    sandbox.ok(Job::Undo);
    assert!(!sandbox.path("out/data").exists());
}

#[test]
fn hostile_and_broken_archives_leave_nothing_behind() {
    use std::io::Write;
    let mut sandbox = Sandbox::new("hostile");
    let archive = sandbox.path("bad.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    zip.start_file("ok.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.start_file("../escaped.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"escaped").unwrap();
    zip.finish().unwrap();
    let broken = sandbox.write("broken.zip", "not a zip");

    fs::create_dir(sandbox.path("out")).unwrap();
    let report = sandbox.run(Job::Extract {
        archives: vec![archive, broken],
        into: sandbox.path("out"),
    });
    assert_eq!(report.errors.len(), 2);
    assert_eq!(fs::read_dir(sandbox.path("out")).unwrap().count(), 0);
    assert!(!sandbox.path("escaped.txt").exists());
}

#[test]
fn undo_leaves_a_replacement_alone() {
    let mut sandbox = Sandbox::new("stale");
    let file = sandbox.write("a.txt", "a");
    let root = sandbox.root.clone();
    sandbox.ok(copy(&file, &root));
    sandbox.ok(Job::Delete(vec![sandbox.path("a - Copy.txt")]));
    sandbox.write("a - Copy.txt", "someone else's work");
    let report = sandbox.run(Job::Undo);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(sandbox.read("a - Copy.txt"), "someone else's work");
    // The entry is gone, so it does not block older ones.
    sandbox.ok(Job::Undo);
}

#[test]
fn invalid_names_are_rejected() {
    let sandbox = Sandbox::new("names");
    let file = sandbox.write("a", "a");
    sandbox.write("b", "b");
    for name in ["b", "x/y", "..", ""] {
        assert!(rename(&file, name).is_err(), "{name:?}");
    }
    if cfg!(windows) {
        for name in ["nul", "com1.txt", "dot.", "q?"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name("com10").is_ok());
    }
    assert!(rename(&file, "A").is_ok());
}

#[test]
fn batch_rename_swaps_names_and_can_be_undone() {
    let mut sandbox = Sandbox::new("batch");
    let a = sandbox.write("a.txt", "a");
    let b = sandbox.write("b.txt", "b");
    sandbox.ok(Job::RenameMany(vec![
        (a.clone(), "b.txt".into()),
        (b.clone(), "a.txt".into()),
    ]));
    assert_eq!(
        (sandbox.read("a.txt"), sandbox.read("b.txt")),
        ("b".into(), "a".into())
    );
    sandbox.ok(Job::Undo);
    assert_eq!(
        (sandbox.read("a.txt"), sandbox.read("b.txt")),
        ("a".into(), "b".into())
    );
    sandbox.ok(Job::Redo);
    assert_eq!(sandbox.read("a.txt"), "b");

    // A taken name leaves everything as it was.
    sandbox.write("c.txt", "c");
    let report = sandbox.run(Job::RenameMany(vec![
        (a, "d.txt".into()),
        (b, "c.txt".into()),
    ]));
    assert_eq!(report.errors.len(), 1);
    assert_eq!(
        (
            sandbox.read("a.txt"),
            sandbox.read("b.txt"),
            sandbox.read("c.txt")
        ),
        ("b".into(), "a".into(), "c".into())
    );
    assert!(!sandbox.path("d.txt").exists());
}

#[test]
fn tar_and_7z_archives_are_extracted() {
    use flate2::write::GzEncoder;

    let mut sandbox = Sandbox::new("formats");
    let packed = |path: &std::path::Path, name: &[u8]| {
        let file = fs::File::create(path).unwrap();
        let mut tar = tar::Builder::new(GzEncoder::new(file, Default::default()));
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        // Written directly, because the builder refuses hostile names.
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_cksum();
        tar.append(&header, &b"alpha"[..]).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
    };
    let good = sandbox.path("good.tar.gz");
    packed(&good, b"inner/a.txt");
    let bad = sandbox.path("bad.tgz");
    packed(&bad, b"../escaped.txt");
    let seven = sandbox.path("seven.7z");
    let mut writer = sevenz_rust2::ArchiveWriter::create(&seven).unwrap();
    writer
        .push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("inner/b.txt"),
            Some(&b"beta"[..]),
        )
        .unwrap();
    writer.finish().unwrap();

    fs::create_dir(sandbox.path("out")).unwrap();
    sandbox.ok(Job::Extract {
        archives: vec![good, seven],
        into: sandbox.path("out"),
    });
    assert_eq!(sandbox.read("out/good/inner/a.txt"), "alpha");
    assert_eq!(sandbox.read("out/seven/inner/b.txt"), "beta");

    let report = sandbox.run(Job::Extract {
        archives: vec![bad],
        into: sandbox.path("out"),
    });
    assert_eq!(report.errors.len(), 1);
    assert!(!sandbox.path("out/bad").exists() && !sandbox.path("out/escaped.txt").exists());
}
