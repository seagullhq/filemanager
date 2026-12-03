//! Remote locations: SFTP, FTP/FTPS, SMB and cloud sync folders.
//!
//! Every network protocol implements [`RemoteBackend`]. The calls block, so
//! the job queue runs them on its worker thread. Transfers report progress
//! through a callback and check a [`CancelToken`] between chunks.

pub mod browse;
// Cloud sync folder detection is ready but not shown by the window.
#[allow(dead_code)]
pub mod cloud;
pub mod creds;
pub mod ftp;
pub mod sftp;
pub mod smb;
pub mod uri;

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

pub use sftp::HostKeyInfo;
pub use uri::{ParsedUri, Scheme};

/// The size of the chunks used by transfers.
pub const CHUNK_SIZE: usize = 64 * 1024;

/// Cancels a running operation. Clones share the same flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// How much the connection protects the data it carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    /// Encrypted, and the server identity is checked.
    Verified,
    /// Protected by Windows networking, which picks the encryption.
    OsManaged,
    /// Plain text. The UI must warn before the user connects.
    Insecure,
}

/// A path on a remote location, always absolute and normalised.
///
/// For SMB the first segment is the share and the rest is relative to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RemotePath {
    segments: Vec<String>,
}

impl RemotePath {
    /// The top of the location.
    pub fn root() -> Self {
        Self::default()
    }

    /// Parses a `/` separated path. `.` and empty parts are dropped and `..`
    /// removes the part before it. A path cannot go above the root.
    pub fn parse(text: &str) -> Result<Self, RemoteError> {
        let mut segments: Vec<String> = Vec::new();
        for part in text.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                other => {
                    check_name(other)?;
                    segments.push(other.to_string());
                }
            }
        }
        Ok(Self { segments })
    }

    /// Adds one name below this path. The name must not contain a separator.
    pub fn join(&self, name: &str) -> Result<Self, RemoteError> {
        check_name(name)?;
        let mut segments = self.segments.clone();
        segments.push(name.to_string());
        Ok(Self { segments })
    }

    /// The path above this one, or `None` at the root.
    pub fn parent(&self) -> Option<Self> {
        if self.segments.is_empty() {
            None
        } else {
            let mut segments = self.segments.clone();
            segments.pop();
            Some(Self { segments })
        }
    }

    /// The last name, or `None` at the root.
    pub fn name(&self) -> Option<&str> {
        self.segments.last().map(String::as_str)
    }

    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    pub fn is_root(&self) -> bool {
        self.segments.is_empty()
    }

    /// The path with `/` separators and a leading `/`.
    pub fn to_posix(&self) -> String {
        format!("/{}", self.segments.join("/"))
    }
}

fn check_name(name: &str) -> Result<(), RemoteError> {
    if name.contains(['\0', '/']) {
        return Err(RemoteError::Failed(
            "A name contains a character that is not allowed".into(),
        ));
    }
    Ok(())
}

/// One item in a remote folder.
#[derive(Clone, Debug)]
pub struct RemoteEntry {
    pub name: String,
    pub path: RemotePath,
    pub is_dir: bool,
    /// A symbolic link. Its target is not followed.
    pub is_link: bool,
    // The remote panel does not show sizes or dates yet.
    #[allow(dead_code)]
    pub size: u64,
    // The remote panel does not show sizes or dates yet.
    #[allow(dead_code)]
    pub modified: Option<SystemTime>,
}

/// Why a remote operation failed.
#[derive(Debug)]
pub enum RemoteError {
    Cancelled,
    NotFound(String),
    AlreadyExists(String),
    /// The server refused the login or the credentials are missing.
    Auth(String),
    /// The server key is not in the known hosts file. The caller shows
    /// the fingerprint and, if the user accepts, calls [`sftp::trust_host_key`].
    UnknownHostKey(Box<HostKeyInfo>),
    /// The server key differs from the one recorded. The connection is refused.
    HostKeyChanged {
        host: String,
        port: u16,
    },
    Unsupported(String),
    Failed(String),
}

impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "The operation was cancelled"),
            Self::NotFound(p) => write!(f, "Not found: {p}"),
            Self::AlreadyExists(p) => write!(f, "Already exists: {p}"),
            Self::Auth(m) => write!(f, "Sign-in failed: {m}"),
            Self::UnknownHostKey(info) => write!(
                f,
                "The server key of {} is not known ({} {})",
                info.host, info.algorithm, info.fingerprint
            ),
            Self::HostKeyChanged { host, port } => write!(
                f,
                "The server key of {host}:{port} changed. The connection was refused"
            ),
            Self::Unsupported(m) => write!(f, "Not supported: {m}"),
            Self::Failed(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for RemoteError {}

impl From<io::Error> for RemoteError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound(error.to_string()),
            io::ErrorKind::AlreadyExists => Self::AlreadyExists(error.to_string()),
            io::ErrorKind::PermissionDenied => Self::Auth(error.to_string()),
            _ => Self::Failed(error.to_string()),
        }
    }
}

/// The operations every remote protocol provides.
///
/// Downloads and uploads never overwrite: an existing target gives
/// [`RemoteError::AlreadyExists`]. A cancelled transfer removes its partial
/// target.
pub trait RemoteBackend: Send {
    // For a connection security indicator, not shown yet.
    #[allow(dead_code)]
    fn security(&self) -> Security;

    /// Lists the items of a folder, without `.` and `..`.
    fn list(&mut self, dir: &RemotePath) -> Result<Vec<RemoteEntry>, RemoteError>;

    /// Describes one item. Fails with `NotFound` when it does not exist.
    fn stat(&mut self, path: &RemotePath) -> Result<RemoteEntry, RemoteError>;

    /// Copies a remote file to a new local file. `progress` receives the
    /// number of bytes copied so far.
    fn download(
        &mut self,
        remote: &RemotePath,
        local: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError>;

    /// Copies a local file to a new remote file.
    fn upload(
        &mut self,
        local: &Path,
        remote: &RemotePath,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError>;

    fn make_dir(&mut self, path: &RemotePath) -> Result<(), RemoteError>;

    /// Renames or moves an item within this location. Fails if `to` exists.
    fn rename(&mut self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError>;

    /// Deletes one file or one empty folder.
    fn delete(&mut self, path: &RemotePath) -> Result<(), RemoteError>;
}

/// Deletes a file or a folder with everything in it. Stops at the first
/// error or when cancelled. Links are removed, not followed.
pub fn delete_tree(
    backend: &mut dyn RemoteBackend,
    path: &RemotePath,
    cancel: &CancelToken,
) -> Result<(), RemoteError> {
    if cancel.is_cancelled() {
        return Err(RemoteError::Cancelled);
    }
    let entry = backend.stat(path)?;
    if entry.is_dir && !entry.is_link {
        for child in backend.list(path)? {
            delete_tree(backend, &child.path, cancel)?;
        }
    }
    backend.delete(path)
}

/// Copies from `reader` to `writer` in chunks, reporting progress and
/// checking the cancel token before each chunk.
pub(crate) fn copy_with_progress(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    progress: &mut dyn FnMut(u64),
    cancel: &CancelToken,
) -> Result<u64, RemoteError> {
    let mut buffer = vec![0u8; CHUNK_SIZE];
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(RemoteError::Cancelled);
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        total += read as u64;
        progress(total);
    }
    writer.flush()?;
    Ok(total)
}

/// Creates the local file for a download. It is never overwritten.
pub(crate) fn create_local(local: &Path) -> Result<File, RemoteError> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(local)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => RemoteError::AlreadyExists(local.display().to_string()),
            _ => RemoteError::from(e),
        })
}

/// Removes a partial local file after a failed download.
pub(crate) fn discard_local(local: &Path) {
    let _ = std::fs::remove_file(local);
}

/// Connection settings shared by [`connect`].
#[derive(Clone, Debug)]
pub struct ConnectOptions {
    /// The known hosts file for SFTP. Usually `~/.ssh/known_hosts`.
    pub known_hosts: std::path::PathBuf,
    /// Whether to look up a saved password when the URI has none.
    pub use_saved_credentials: bool,
    /// The folder searched for unencrypted default key files (`id_ed25519`,
    /// `id_ecdsa`, `id_rsa`). `None` means `~/.ssh`.
    pub key_dir: Option<std::path::PathBuf>,
    /// An extra PEM certificate file trusted for FTPS, in addition to the
    /// Windows trust store. Used for private or self-signed servers.
    pub ca_file: Option<std::path::PathBuf>,
}

impl ConnectOptions {
    /// The default options: `~/.ssh/known_hosts`, keys from `~/.ssh`, saved
    /// passwords used, no extra CA file.
    pub fn default_for_user() -> Option<Self> {
        let home = dirs::home_dir()?;
        Some(Self {
            known_hosts: home.join(".ssh").join("known_hosts"),
            use_saved_credentials: true,
            key_dir: Some(home.join(".ssh")),
            ca_file: None,
        })
    }
}

/// Opens a connection for a parsed URI. The URI password, when present, is
/// used for this connection only and is never saved.
pub fn connect(
    parsed: &ParsedUri,
    options: &ConnectOptions,
) -> Result<Box<dyn RemoteBackend>, RemoteError> {
    let uri = &parsed.uri;
    let saved = if parsed.password.is_none() && options.use_saved_credentials {
        creds::load(&creds::target_name(uri))?
    } else {
        None
    };
    let password = parsed
        .password
        .clone()
        .or_else(|| saved.map(|credential| credential.password));

    match uri.scheme {
        Scheme::Sftp => {
            let user = uri
                .user
                .clone()
                .ok_or_else(|| RemoteError::Auth("SFTP needs a user name in the address".into()))?;
            let backend = sftp::SftpBackend::connect(
                &sftp::SftpTarget {
                    host: uri.host.clone(),
                    port: uri.port,
                    user,
                },
                password.as_ref(),
                &options.known_hosts,
                options.key_dir.as_deref(),
            )?;
            Ok(Box::new(backend))
        }
        Scheme::Ftp => ftp::connect(uri, password.as_ref(), false, None),
        Scheme::Ftps => ftp::connect(uri, password.as_ref(), true, options.ca_file.as_deref()),
        Scheme::Smb => Ok(Box::new(smb::SmbBackend::connect(uri, password.as_ref())?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_path_normalises() {
        let path = RemotePath::parse("/a//b/./c/../d/").unwrap();
        assert_eq!(path.to_posix(), "/a/b/d");
        assert_eq!(RemotePath::parse("/../..").unwrap(), RemotePath::root());
        assert_eq!(path.parent().unwrap().to_posix(), "/a/b");
        assert_eq!(path.name(), Some("d"));
        assert!(RemotePath::root().parent().is_none());
    }

    #[test]
    fn remote_path_rejects_nul_and_join_separator() {
        assert!(RemotePath::parse("/a\0b").is_err());
        assert!(RemotePath::root().join("x/y").is_err());
        assert_eq!(RemotePath::root().join("x").unwrap().to_posix(), "/x");
    }

    #[test]
    fn cancel_token_is_shared_between_clones() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn copy_stops_when_cancelled() {
        let token = CancelToken::new();
        token.cancel();
        let mut reader: &[u8] = b"data";
        let mut writer = Vec::new();
        let result = copy_with_progress(&mut reader, &mut writer, &mut |_| {}, &token);
        assert!(matches!(result, Err(RemoteError::Cancelled)));
        assert!(writer.is_empty());
    }

    #[test]
    fn copy_reports_progress() {
        let token = CancelToken::new();
        let data = vec![7u8; CHUNK_SIZE + 10];
        let mut reader: &[u8] = &data;
        let mut writer = Vec::new();
        let mut seen = Vec::new();
        let total =
            copy_with_progress(&mut reader, &mut writer, &mut |n| seen.push(n), &token).unwrap();
        assert_eq!(total as usize, data.len());
        assert_eq!(writer, data);
        assert_eq!(seen.last().copied(), Some(total));
    }
}
