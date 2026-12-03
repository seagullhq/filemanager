//! A navigable session over a [`RemoteBackend`]. The session keeps one
//! folder open, lists it, and moves files and folders between that folder and
//! this computer.
//!
//! Names passed to the methods are names inside the open folder, never paths.
//! They are checked first, so a name cannot leave the folder.

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::{CancelToken, RemoteBackend, RemoteEntry, RemoteError, RemotePath, delete_tree};

/// A remote location with one folder open and that folder's listing.
pub struct Browser {
    backend: Box<dyn RemoteBackend>,
    here: RemotePath,
    entries: Vec<RemoteEntry>,
}

impl Browser {
    /// Opens the top of the location and lists it.
    pub fn new(mut backend: Box<dyn RemoteBackend>) -> Result<Self, RemoteError> {
        let here = RemotePath::root();
        let entries = backend.list(&here)?;
        Ok(Self {
            backend,
            here,
            entries,
        })
    }

    /// The open folder as text, from the top of the location.
    pub fn location(&self) -> String {
        format!("/{}", self.here.segments.join("/"))
    }

    /// Opens each folder of `path` in turn, from the top.
    pub fn go_to(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        for segment in &path.segments {
            self.open(segment)?;
        }
        Ok(())
    }

    /// The open folder.
    // The remote panel does not use it yet.
    #[allow(dead_code)]
    pub fn here(&self) -> &RemotePath {
        &self.here
    }

    /// The items of the open folder.
    pub fn entries(&self) -> &[RemoteEntry] {
        &self.entries
    }

    /// Enters a folder of the open folder. Fails if the name is not listed
    /// or is not a folder. Links are not entered.
    pub fn open(&mut self, name: &str) -> Result<(), RemoteError> {
        let entry = self.entry_named(name)?;
        if !is_folder(&entry) {
            return Err(RemoteError::Failed(format!("Not a folder: {name}")));
        }
        self.show(entry.path)
    }

    /// Moves to the parent folder. The root stays the root.
    pub fn up(&mut self) -> Result<(), RemoteError> {
        let target = parent_or_self(&self.here);
        self.show(target)
    }

    /// Lists the open folder again.
    pub fn refresh(&mut self) -> Result<(), RemoteError> {
        let here = self.here.clone();
        self.show(here)
    }

    /// Copies an item into `destination_dir`. A file becomes
    /// `destination_dir/name`. A folder is copied recursively and its local
    /// folders are created. Existing local files are never overwritten.
    /// Links are skipped inside folders. Returns the local path written.
    pub fn download(
        &mut self,
        name: &str,
        destination_dir: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<PathBuf, RemoteError> {
        let entry = self.entry_named(name)?;
        let local = local_target(destination_dir, name)?;
        if entry.is_link {
            return Err(RemoteError::Unsupported("Links are not downloaded".into()));
        }
        if entry.is_dir {
            let mut done = 0;
            download_tree(
                self.backend.as_mut(),
                &entry.path,
                &local,
                progress,
                cancel,
                &mut done,
            )?;
        } else {
            ensure_local_absent(&local)?;
            self.backend
                .download(&entry.path, &local, progress, cancel)?;
        }
        Ok(local)
    }

    /// Copies a local file or folder into the open folder. Fails with
    /// `AlreadyExists` if the name is already there. Symbolic links are not
    /// followed: a top-level link is refused and links inside a folder are
    /// skipped.
    pub fn upload(
        &mut self,
        local: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<(), RemoteError> {
        let name = utf8_name(local.file_name().unwrap_or(OsStr::new("")))?;
        let meta = fs::symlink_metadata(local)?;
        if meta.file_type().is_symlink() {
            return Err(RemoteError::Unsupported(
                "Symbolic links are not uploaded".into(),
            ));
        }
        let target = child_path(&self.here, name)?;
        let outcome = match self.ensure_absent(&target) {
            Ok(()) if meta.is_dir() => {
                let mut done = 0;
                upload_tree(
                    self.backend.as_mut(),
                    local,
                    &target,
                    progress,
                    cancel,
                    &mut done,
                )
            }
            Ok(()) if meta.is_file() => self
                .backend
                .upload(local, &target, progress, cancel)
                .map(|_| ()),
            Ok(()) => Err(RemoteError::Unsupported(
                "Only files and folders can be uploaded".into(),
            )),
            Err(error) => Err(error),
        };
        self.finish(outcome)
    }

    /// Creates a folder in the open folder.
    pub fn make_folder(&mut self, name: &str) -> Result<(), RemoteError> {
        let target = child_path(&self.here, name)?;
        let outcome = match self.ensure_absent(&target) {
            Ok(()) => self.backend.make_dir(&target),
            Err(error) => Err(error),
        };
        self.finish(outcome)
    }

    /// Deletes a file or a folder with everything in it. Links are removed,
    /// not followed.
    pub fn delete(&mut self, name: &str) -> Result<(), RemoteError> {
        let entry = self.entry_named(name)?;
        let outcome = delete_tree(self.backend.as_mut(), &entry.path, &CancelToken::new());
        self.finish(outcome)
    }

    /// Renames an item of the open folder. Fails with `AlreadyExists` if
    /// `to` is already there.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), RemoteError> {
        let source = self.entry_named(from)?.path;
        let target = child_path(&self.here, to)?;
        let outcome = match self.ensure_absent(&target) {
            Ok(()) => self.backend.rename(&source, &target),
            Err(error) => Err(error),
        };
        self.finish(outcome)
    }

    fn show(&mut self, dir: RemotePath) -> Result<(), RemoteError> {
        let entries = self.backend.list(&dir)?;
        self.here = dir;
        self.entries = entries;
        Ok(())
    }

    /// Relists the open folder after a change, then returns the outcome of
    /// the change. The outcome error wins over a listing error.
    fn finish<T>(&mut self, outcome: Result<T, RemoteError>) -> Result<T, RemoteError> {
        let listed = self.refresh();
        let value = outcome?;
        listed?;
        Ok(value)
    }

    fn entry_named(&self, name: &str) -> Result<RemoteEntry, RemoteError> {
        validate_name(name)?;
        self.entries
            .iter()
            .find(|entry| entry.name == name)
            .cloned()
            .ok_or_else(|| RemoteError::NotFound(name.to_string()))
    }

    /// Fails with `AlreadyExists` when something is at `path`.
    fn ensure_absent(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        match self.backend.stat(path) {
            Ok(_) => Err(RemoteError::AlreadyExists(path.to_posix())),
            Err(RemoteError::NotFound(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// True for a real folder. A link to a folder is not a folder here.
fn is_folder(entry: &RemoteEntry) -> bool {
    entry.is_dir && !entry.is_link
}

/// The path above `path`, or `path` itself at the root.
fn parent_or_self(path: &RemotePath) -> RemotePath {
    path.parent().unwrap_or_else(|| path.clone())
}

/// Checks that `name` is one plain name: not empty, not `.` or `..`, and with
/// no separator, NUL or `..` in it.
fn validate_name(name: &str) -> Result<(), RemoteError> {
    let bad =
        name.is_empty() || name == "." || name.contains("..") || name.contains(['/', '\\', '\0']);
    if bad {
        return Err(RemoteError::Failed(format!(
            "The name is not valid: {name}"
        )));
    }
    Ok(())
}

/// The path of `name` inside `dir`, after checking the name.
fn child_path(dir: &RemotePath, name: &str) -> Result<RemotePath, RemoteError> {
    validate_name(name)?;
    dir.join(name)
}

/// The local path of `name` inside `dir`. The name must be one normal
/// component, so a drive prefix or a root cannot replace `dir`.
fn local_target(dir: &Path, name: &str) -> Result<PathBuf, RemoteError> {
    validate_name(name)?;
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(dir.join(name)),
        _ => Err(RemoteError::Failed(format!(
            "The name is not valid: {name}"
        ))),
    }
}

fn utf8_name(name: &OsStr) -> Result<&str, RemoteError> {
    name.to_str()
        .ok_or_else(|| RemoteError::Failed("The name is not valid text".into()))
}

/// Anything at `local`, a link included, counts as existing.
fn ensure_local_absent(local: &Path) -> Result<(), RemoteError> {
    if fs::symlink_metadata(local).is_ok() {
        return Err(RemoteError::AlreadyExists(local.display().to_string()));
    }
    Ok(())
}

fn check_cancel(cancel: &CancelToken) -> Result<(), RemoteError> {
    if cancel.is_cancelled() {
        Err(RemoteError::Cancelled)
    } else {
        Ok(())
    }
}

/// Downloads a folder. `done` holds the bytes copied so far, so progress
/// reports a running total.
fn download_tree(
    backend: &mut dyn RemoteBackend,
    remote: &RemotePath,
    local: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &CancelToken,
    done: &mut u64,
) -> Result<(), RemoteError> {
    check_cancel(cancel)?;
    if fs::symlink_metadata(local).is_ok() && !local.is_dir() {
        return Err(RemoteError::AlreadyExists(local.display().to_string()));
    }
    fs::create_dir_all(local)?;
    for child in backend.list(remote)? {
        validate_name(&child.name)?;
        if child.is_link {
            continue;
        }
        let target = local.join(&child.name);
        if is_folder(&child) {
            download_tree(backend, &child.path, &target, progress, cancel, done)?;
        } else {
            let base = *done;
            let copied =
                backend.download(&child.path, &target, &mut |n| progress(base + n), cancel)?;
            *done = base + copied;
        }
    }
    Ok(())
}

/// Uploads a local folder. `done` holds the bytes copied so far, so progress
/// reports a running total.
fn upload_tree(
    backend: &mut dyn RemoteBackend,
    local: &Path,
    remote: &RemotePath,
    progress: &mut dyn FnMut(u64),
    cancel: &CancelToken,
    done: &mut u64,
) -> Result<(), RemoteError> {
    check_cancel(cancel)?;
    backend.make_dir(remote)?;
    for item in fs::read_dir(local)? {
        let item = item?;
        let path = item.path();
        let file_name = item.file_name();
        let name = utf8_name(&file_name)?;
        validate_name(name)?;
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = remote.join(name)?;
        if meta.is_dir() {
            upload_tree(backend, &path, &target, progress, cancel, done)?;
        } else if meta.is_file() {
            let base = *done;
            let copied = backend.upload(&path, &target, &mut |n| progress(base + n), cancel)?;
            *done = base + copied;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, is_link: bool) -> RemoteEntry {
        RemoteEntry {
            name: name.into(),
            path: RemotePath::root().join(name).unwrap(),
            is_dir,
            is_link,
            size: 0,
            modified: None,
        }
    }

    #[test]
    fn names_are_checked() {
        for bad in ["", ".", "..", "a/b", "a\\b", "a..b", "..x", "x\0y"] {
            assert!(validate_name(bad).is_err(), "{bad:?} should be refused");
        }
        for good in ["file.txt", "my folder", ".hidden", "a.b.c"] {
            assert!(validate_name(good).is_ok(), "{good:?} should be accepted");
        }
    }

    #[test]
    fn child_path_joins_one_name() {
        let dir = RemotePath::parse("/a/b").unwrap();
        assert_eq!(child_path(&dir, "c.txt").unwrap().to_posix(), "/a/b/c.txt");
        assert!(child_path(&dir, "../x").is_err());
        assert!(child_path(&dir, "x/y").is_err());
    }

    #[test]
    fn local_target_stays_inside_directory() {
        let dir = Path::new("dest");
        assert_eq!(local_target(dir, "f.txt").unwrap(), dir.join("f.txt"));
        assert!(local_target(dir, "..").is_err());
        assert!(local_target(dir, "../up").is_err());
        assert!(local_target(dir, "/etc").is_err());
        assert!(local_target(dir, "").is_err());
    }

    #[test]
    fn up_keeps_root() {
        let deep = RemotePath::parse("/a/b").unwrap();
        assert_eq!(parent_or_self(&deep).to_posix(), "/a");
        assert_eq!(parent_or_self(&RemotePath::root()), RemotePath::root());
    }

    #[test]
    fn only_real_folders_are_folders() {
        assert!(is_folder(&entry("dir", true, false)));
        assert!(!is_folder(&entry("link", true, true)));
        assert!(!is_folder(&entry("file", false, false)));
    }
}

#[cfg(test)]
mod integration_tests {
    //! Needs an FTP server on 127.0.0.1:2121 with user `user` / password `pass`
    //! and full permissions on its root. Run with `cargo test browse -- --ignored`.
    use super::*;
    use crate::remote::{ConnectOptions, connect, uri};

    fn open_browser() -> Browser {
        let parsed = uri::parse("ftp://user:pass@127.0.0.1:2121/").unwrap();
        let options = ConnectOptions {
            known_hosts: PathBuf::new(),
            use_saved_credentials: false,
            key_dir: None,
            ca_file: None,
        };
        let backend = connect(&parsed, &options).expect("connect");
        Browser::new(backend).expect("list root")
    }

    fn names(browser: &Browser) -> Vec<String> {
        let mut names: Vec<String> = browser.entries().iter().map(|e| e.name.clone()).collect();
        names.sort();
        names
    }

    fn local_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("browse_itest_{}_{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    #[ignore]
    fn navigate_and_manage_items() {
        let mut browser = open_browser();
        if names(&browser).iter().any(|n| n == "browse_nav") {
            browser.delete("browse_nav").unwrap();
        }
        let local = local_dir("nav");
        fs::write(local.join("note.txt"), b"hello").unwrap();
        let cancel = CancelToken::new();

        browser.make_folder("browse_nav").unwrap();
        assert!(browser.here().is_root());
        browser.open("browse_nav").unwrap();
        assert_eq!(browser.here().to_posix(), "/browse_nav");

        browser.make_folder("sub").unwrap();
        assert!(matches!(
            browser.make_folder("sub"),
            Err(RemoteError::AlreadyExists(_))
        ));
        assert!(matches!(
            browser.open("missing"),
            Err(RemoteError::NotFound(_))
        ));
        browser
            .upload(&local.join("note.txt"), &mut |_| {}, &cancel)
            .unwrap();
        assert!(browser.open("note.txt").is_err(), "a file is not entered");
        assert!(matches!(
            browser.upload(&local.join("note.txt"), &mut |_| {}, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        browser.rename("note.txt", "renamed.txt").unwrap();
        browser.refresh().unwrap();
        assert_eq!(names(&browser), vec!["renamed.txt", "sub"]);

        browser.up().unwrap();
        assert!(browser.here().is_root());
        browser.up().unwrap();
        assert!(browser.here().is_root(), "root stays root");

        browser.delete("browse_nav").unwrap();
        assert!(!names(&browser).iter().any(|n| n == "browse_nav"));
        let _ = fs::remove_dir_all(&local);
    }

    #[test]
    #[ignore]
    fn transfer_files_and_folders() {
        let mut browser = open_browser();
        if names(&browser).iter().any(|n| n == "browse_xfer") {
            browser.delete("browse_xfer").unwrap();
        }
        browser.make_folder("browse_xfer").unwrap();
        browser.open("browse_xfer").unwrap();
        let cancel = CancelToken::new();

        let src = local_dir("src");
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        fs::create_dir_all(src.join("tree").join("inner")).unwrap();
        fs::write(src.join("tree").join("a.bin"), &big).unwrap();
        fs::write(src.join("tree").join("inner").join("b.txt"), b"bee").unwrap();

        // Upload a folder. The progress total covers every file.
        let mut last = 0u64;
        browser
            .upload(&src.join("tree"), &mut |n| last = n, &cancel)
            .unwrap();
        assert_eq!(last, 200_003);
        assert!(matches!(
            browser.upload(&src.join("tree"), &mut |_| {}, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        // Download the folder into a new local folder.
        let dst = local_dir("dst");
        let saved = browser
            .download("tree", &dst, &mut |_| {}, &cancel)
            .unwrap();
        assert_eq!(saved, dst.join("tree"));
        assert_eq!(fs::read(dst.join("tree").join("a.bin")).unwrap(), big);
        assert_eq!(
            fs::read(dst.join("tree").join("inner").join("b.txt")).unwrap(),
            b"bee"
        );
        assert!(matches!(
            browser.download("tree", &dst, &mut |_| {}, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        // Download one file, then refuse to overwrite it.
        fs::write(src.join("one.txt"), b"single").unwrap();
        browser
            .upload(&src.join("one.txt"), &mut |_| {}, &cancel)
            .unwrap();
        browser
            .download("one.txt", &dst, &mut |_| {}, &cancel)
            .unwrap();
        assert_eq!(fs::read(dst.join("one.txt")).unwrap(), b"single");
        assert!(matches!(
            browser.download("one.txt", &dst, &mut |_| {}, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        // Names that try to leave the folder are refused.
        assert!(browser.download("..", &dst, &mut |_| {}, &cancel).is_err());

        // A cancelled folder download writes nothing.
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let dst2 = local_dir("cancel");
        assert!(matches!(
            browser.download("tree", &dst2, &mut |_| {}, &cancelled),
            Err(RemoteError::Cancelled)
        ));
        assert!(!dst2.join("tree").exists());

        // Clean up the remote and local scratch folders.
        browser.up().unwrap();
        browser.delete("browse_xfer").unwrap();
        for dir in [&src, &dst, &dst2] {
            let _ = fs::remove_dir_all(dir);
        }
    }
}
