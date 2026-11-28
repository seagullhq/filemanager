//! SMB shares. An `smb://server/share/path` address becomes the UNC path
//! `\\server\share\path`, which the standard file functions open. A
//! password is given to `WNetAddConnection2W` for the share, as a temporary
//! connection that Windows does not save. Without a password the current
//! Windows sign-in is used.
//!
//! The paths passed to [`RemoteBackend`] methods start with the share name,
//! as in the parsed address. The root (no share) is not supported.

use std::fs;
use std::path::{Path, PathBuf};

use super::creds::Secret;
use super::uri::RemoteUri;
use super::{
    CancelToken, RemoteBackend, RemoteEntry, RemoteError, RemotePath, Security, copy_with_progress,
    create_local, discard_local,
};

/// Builds the UNC path of an item, such as `\\nas\Media\films`. Returns
/// `None` for the root, which has no UNC form.
pub fn unc_path(host: &str, path: &RemotePath) -> Option<PathBuf> {
    if path.is_root() {
        return None;
    }
    let mut text = format!(r"\\{host}");
    for segment in path.segments() {
        text.push('\\');
        text.push_str(segment);
    }
    Some(PathBuf::from(text))
}

/// An SMB share connection. Clones are not possible; one backend owns the connection.
pub struct SmbBackend {
    host: String,
    /// The `\\host\share` name of a connection made with a password. It is removed on drop.
    connection: Option<String>,
}

impl SmbBackend {
    /// Opens the share named in the address. With a password, a temporary
    /// connection is made for this session; otherwise the current Windows
    /// sign-in is used.
    pub fn connect(uri: &RemoteUri, password: Option<&Secret>) -> Result<Self, RemoteError> {
        let share = uri
            .path
            .segments()
            .first()
            .ok_or_else(|| RemoteError::Failed("An SMB address needs a share".into()))?;
        let remote_name = format!(r"\\{}\{}", uri.host, share);
        let connection = match (&uri.user, password) {
            (Some(user), Some(secret)) => {
                platform::add_connection(&remote_name, user, secret.expose())?;
                Some(remote_name)
            }
            _ => None,
        };
        Ok(Self {
            host: uri.host.clone(),
            connection,
        })
    }

    fn local(&self, path: &RemotePath) -> Result<PathBuf, RemoteError> {
        unc_path(&self.host, path).ok_or_else(|| {
            RemoteError::Unsupported("Listing the shares of a server is not supported".into())
        })
    }
}

fn entry_from_meta(path: &RemotePath, meta: &fs::Metadata) -> RemoteEntry {
    RemoteEntry {
        name: path.name().unwrap_or("").to_string(),
        path: path.clone(),
        is_dir: meta.is_dir(),
        is_link: meta.file_type().is_symlink(),
        size: if meta.is_dir() { 0 } else { meta.len() },
        modified: meta.modified().ok(),
    }
}

impl Drop for SmbBackend {
    fn drop(&mut self) {
        if let Some(name) = self.connection.take() {
            platform::cancel_connection(&name);
        }
    }
}

impl RemoteBackend for SmbBackend {
    fn security(&self) -> Security {
        Security::OsManaged
    }

    fn list(&mut self, dir: &RemotePath) -> Result<Vec<RemoteEntry>, RemoteError> {
        let mut entries = Vec::new();
        for item in fs::read_dir(self.local(dir)?)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            let meta = fs::symlink_metadata(item.path())?;
            entries.push(entry_from_meta(&dir.join(&name)?, &meta));
        }
        Ok(entries)
    }

    fn stat(&mut self, path: &RemotePath) -> Result<RemoteEntry, RemoteError> {
        let meta = fs::symlink_metadata(self.local(path)?)?;
        Ok(entry_from_meta(path, &meta))
    }

    fn download(
        &mut self,
        remote: &RemotePath,
        local: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError> {
        let mut source = fs::File::open(self.local(remote)?)?;
        let mut target = create_local(local)?;
        match copy_with_progress(&mut source, &mut target, progress, cancel) {
            Ok(total) => Ok(total),
            Err(error) => {
                drop(target);
                discard_local(local);
                Err(error)
            }
        }
    }

    fn upload(
        &mut self,
        local: &Path,
        remote: &RemotePath,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError> {
        let target_path = self.local(remote)?;
        let mut source = fs::File::open(local)?;
        let mut target = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target_path)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => RemoteError::AlreadyExists(remote.to_posix()),
                _ => RemoteError::from(e),
            })?;
        match copy_with_progress(&mut source, &mut target, progress, cancel) {
            Ok(total) => Ok(total),
            Err(error) => {
                drop(target);
                let _ = fs::remove_file(&target_path);
                Err(error)
            }
        }
    }

    fn make_dir(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        fs::create_dir(self.local(path)?).map_err(RemoteError::from)
    }

    fn rename(&mut self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        let target = self.local(to)?;
        if target.symlink_metadata().is_ok() {
            return Err(RemoteError::AlreadyExists(to.to_posix()));
        }
        fs::rename(self.local(from)?, target).map_err(RemoteError::from)
    }

    fn delete(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        let local = self.local(path)?;
        let meta = fs::symlink_metadata(&local)?;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir(local).map_err(RemoteError::from)
        } else {
            fs::remove_file(local).map_err(RemoteError::from)
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::NO_ERROR;
    use windows_sys::Win32::NetworkManagement::WNet::{
        CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection2W,
        WNetCancelConnection2W,
    };

    use crate::remote::RemoteError;

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Connects to `\\host\share` with a user name and password.
    pub fn add_connection(remote: &str, user: &str, password: &str) -> Result<(), RemoteError> {
        let remote_w = wide(remote);
        let user_w = wide(user);
        let password_w = wide(password);
        let resource = NETRESOURCEW {
            dwScope: 0,
            dwType: RESOURCETYPE_DISK,
            dwDisplayType: 0,
            dwUsage: 0,
            lpLocalName: std::ptr::null_mut(),
            lpRemoteName: remote_w.as_ptr().cast_mut(),
            lpComment: std::ptr::null_mut(),
            lpProvider: std::ptr::null_mut(),
        };
        // SAFETY: every pointer refers to a live, NUL-terminated buffer for the
        // duration of the call. CONNECT_TEMPORARY keeps Windows from saving the password.
        let code = unsafe {
            WNetAddConnection2W(
                &resource,
                password_w.as_ptr(),
                user_w.as_ptr(),
                CONNECT_TEMPORARY,
            )
        };
        if code == NO_ERROR {
            Ok(())
        } else {
            // The message gives the Windows error code only. It never includes the password.
            Err(RemoteError::Auth(format!(
                "the share refused the sign-in (Windows error {code})"
            )))
        }
    }

    /// Removes a connection made by [`add_connection`]. Errors are ignored.
    pub fn cancel_connection(remote: &str) {
        let remote_w = wide(remote);
        // SAFETY: `remote_w` is a valid NUL-terminated string.
        unsafe {
            WNetCancelConnection2W(remote_w.as_ptr(), 0, 0);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use crate::remote::RemoteError;

    pub fn add_connection(_remote: &str, _user: &str, _password: &str) -> Result<(), RemoteError> {
        Err(RemoteError::Unsupported(
            "SMB needs Windows networking".into(),
        ))
    }

    pub fn cancel_connection(_remote: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_path_maps_segments() {
        let path = RemotePath::parse("/Media/films/2020/a.mkv").unwrap();
        assert_eq!(
            unc_path("nas", &path),
            Some(PathBuf::from(r"\\nas\Media\films\2020\a.mkv"))
        );
        assert_eq!(unc_path("nas", &RemotePath::root()), None);
    }
}
