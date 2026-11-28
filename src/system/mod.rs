//! System services that the window does not use yet: permissions, elevation,
//! secure delete, structured logging and localized text.
//!
//! Nothing here depends on the UI. The window calls these functions when the
//! features are wired in.

pub mod elevation;
pub mod job;
pub mod localization;
pub mod logging;
pub mod permissions;
pub mod secure_delete;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A new, empty folder under the temp folder. Each test uses its own.
    pub(crate) fn scratch_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("fm-system-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create scratch folder");
        dir
    }
}
