//! Structured log in JSON lines, one object per line, with size-based rotation.
//!
//! Each line holds a time, a level, an event name and string fields. The API
//! takes only such strings. It has no way to write file contents, and callers
//! must not pass them: log names and counts, not data.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value, json};

/// How serious an entry is. Entries below the logger's minimum are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// When the log file is moved aside, and how many old files are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rotation {
    /// The file is rotated before a line would make it larger than this.
    pub max_bytes: u64,
    /// Old files kept as `name.1` to `name.N`. Zero keeps none.
    pub keep: u32,
}

impl Default for Rotation {
    /// The app's rule: rotate at 1 MB and keep one old file, `app.log.1`.
    fn default() -> Self {
        Rotation {
            max_bytes: 1024 * 1024,
            keep: 1,
        }
    }
}

/// Appends entries to one log file. Safe to share between threads.
pub struct Logger {
    path: PathBuf,
    rotation: Rotation,
    minimum: Level,
    // Serializes writes and rotations from several threads.
    lock: Mutex<()>,
}

impl Logger {
    /// A logger for `path`. The folder must exist when entries are written.
    pub fn new(path: impl Into<PathBuf>, rotation: Rotation) -> Self {
        Logger {
            path: path.into(),
            rotation,
            minimum: Level::Info,
            lock: Mutex::new(()),
        }
    }

    /// Drops entries below `level`. The default is `Info`.
    pub fn with_minimum(mut self, level: Level) -> Self {
        self.minimum = level;
        self
    }

    /// The file this logger writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes one entry. `fields` are name and value pairs of text.
    pub fn log(&self, level: Level, event: &str, fields: &[(&str, &str)]) -> io::Result<()> {
        if level < self.minimum {
            return Ok(());
        }
        let mut data = Map::new();
        for (name, value) in fields {
            data.insert((*name).to_string(), Value::String((*value).to_string()));
        }
        let entry = json!({
            "time": jiff::Timestamp::now().to_string(),
            "level": level.name(),
            "event": event,
            "fields": Value::Object(data),
        });
        let mut line = serde_json::to_string(&entry).map_err(io::Error::other)?;
        line.push('\n');

        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let size = fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if size > 0 && size + line.len() as u64 > self.rotation.max_bytes {
            self.rotate()?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())
    }

    /// Moves `name` to `name.1`, `name.1` to `name.2`, and so on, dropping the oldest.
    fn rotate(&self) -> io::Result<()> {
        if self.rotation.keep == 0 {
            return remove_if_present(&self.path);
        }
        remove_if_present(&self.backup(self.rotation.keep))?;
        for index in (1..self.rotation.keep).rev() {
            let from = self.backup(index);
            if from.exists() {
                fs::rename(&from, self.backup(index + 1))?;
            }
        }
        fs::rename(&self.path, self.backup(1))
    }

    fn backup(&self, index: u32) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{index}"));
        self.path.with_file_name(name)
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The app's log file, `%LOCALAPPDATA%\filemanager-rust\app.log`.
pub fn default_path() -> io::Result<PathBuf> {
    let base = dirs::data_local_dir().ok_or_else(|| io::Error::other("no local data folder"))?;
    Ok(base.join("filemanager-rust").join("app.log"))
}

/// The logger that `init` starts and `log` writes to.
static LOGGER: Mutex<Option<Logger>> = Mutex::new(None);

fn active() -> std::sync::MutexGuard<'static, Option<Logger>> {
    LOGGER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Starts logging to `path` with the default rotation, creating its folder.
/// A later call replaces the logger.
pub fn init(path: &Path) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    *active() = Some(Logger::new(path, Rotation::default()));
    Ok(())
}

/// Writes one entry to the log started by `init`, with the text as field `message`.
/// Fails when `init` has not run or the file cannot be written.
pub fn log(level: Level, message: &str) -> io::Result<()> {
    match active().as_ref() {
        Some(logger) => logger.log(level, "app", &[("message", message)]),
        None => Err(io::Error::other("logging is not initialized")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::tests::scratch_dir;

    #[test]
    fn default_rotation_is_one_megabyte_and_one_old_file() {
        let rotation = Rotation::default();
        assert_eq!(rotation.max_bytes, 1024 * 1024);
        assert_eq!(rotation.keep, 1);
    }

    #[test]
    fn default_path_is_the_app_log_in_the_data_folder() {
        let path = default_path().expect("local data folder");
        assert!(path.ends_with(Path::new("filemanager-rust").join("app.log")));
    }

    #[test]
    fn the_default_rotation_moves_the_log_to_app_log_1_at_one_megabyte() {
        let dir = scratch_dir("log-default-rotate");
        let logger = Logger::new(dir.join("app.log"), Rotation::default());
        let pad = "x".repeat(200);
        for _ in 0..6000 {
            logger
                .log(Level::Info, "tick", &[("pad", &pad)])
                .expect("write");
        }
        assert!(dir.join("app.log.1").exists());
        assert!(!dir.join("app.log.2").exists());
        assert!(fs::metadata(dir.join("app.log")).expect("meta").len() <= 1024 * 1024);
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn init_then_log_writes_a_json_line_to_the_given_path() {
        let dir = scratch_dir("log-init");
        let path = dir.join("nested").join("app.log");
        init(&path).expect("init creates the folder");
        log(Level::Warn, "copy failed").expect("write");
        let text = fs::read_to_string(&path).expect("read");
        let value: Value = serde_json::from_str(text.trim_end()).expect("valid json");
        assert_eq!(value["level"], "warn");
        assert_eq!(value["fields"]["message"], "copy failed");
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn entries_are_json_lines_with_fields() {
        let dir = scratch_dir("log-lines");
        let logger = Logger::new(dir.join("app.jsonl"), Rotation::default());
        logger
            .log(
                Level::Info,
                "job.done",
                &[("files", "3"), ("note", "a \"quoted\"\nline")],
            )
            .expect("write");
        let text = fs::read_to_string(dir.join("app.jsonl")).expect("read");
        assert_eq!(text.lines().count(), 1);
        let value: Value = serde_json::from_str(text.trim_end()).expect("valid json");
        assert_eq!(value["event"], "job.done");
        assert_eq!(value["level"], "info");
        assert_eq!(value["fields"]["note"], "a \"quoted\"\nline");
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn entries_below_the_minimum_are_dropped() {
        let dir = scratch_dir("log-minimum");
        let logger =
            Logger::new(dir.join("app.jsonl"), Rotation::default()).with_minimum(Level::Warn);
        logger.log(Level::Info, "quiet", &[]).expect("write");
        assert!(!dir.join("app.jsonl").exists());
        logger.log(Level::Error, "loud", &[]).expect("write");
        assert!(dir.join("app.jsonl").exists());
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn the_file_rotates_and_keeps_only_the_chosen_number() {
        let dir = scratch_dir("log-rotate");
        let rotation = Rotation {
            max_bytes: 300,
            keep: 2,
        };
        let logger = Logger::new(dir.join("app.jsonl"), rotation);
        for index in 0..20 {
            logger
                .log(Level::Info, "tick", &[("n", &index.to_string())])
                .expect("write");
        }
        assert!(dir.join("app.jsonl").exists());
        assert!(dir.join("app.jsonl.1").exists());
        assert!(dir.join("app.jsonl.2").exists());
        assert!(!dir.join("app.jsonl.3").exists());
        for name in ["app.jsonl", "app.jsonl.1", "app.jsonl.2"] {
            let text = fs::read_to_string(dir.join(name)).expect("read");
            assert!(text.len() as u64 <= rotation.max_bytes);
            for line in text.lines() {
                serde_json::from_str::<Value>(line).expect("each line is json");
            }
        }
        fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn zero_kept_files_only_truncates_the_log() {
        let dir = scratch_dir("log-keep-zero");
        let rotation = Rotation {
            max_bytes: 200,
            keep: 0,
        };
        let logger = Logger::new(dir.join("app.jsonl"), rotation);
        for _ in 0..10 {
            logger
                .log(Level::Info, "tick", &[("pad", "xxxxxxxxxxxxxxxx")])
                .expect("write");
        }
        assert!(!dir.join("app.jsonl.1").exists());
        fs::remove_dir_all(&dir).expect("clean up");
    }
}
