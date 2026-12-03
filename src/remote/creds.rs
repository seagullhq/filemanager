//! Passwords in the Windows Credential Manager.
//!
//! An entry is a generic credential named `filemanager-rust:<scheme>://<user>@<host>:<port>`.
//! The password is the blob of the entry. Passwords are saved only when the
//! user asks for it, never because an address carried one.

use std::fmt;

use super::RemoteError;
use super::uri::RemoteUri;

/// A password. It has no `Display`, and `Debug` hides the text.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// The password text. Use it only to pass the password to a protocol library.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// A saved user name and password.
#[derive(Clone, Debug)]
pub struct StoredCredential {
    // Read by `save`, which the window does not call yet.
    #[allow(dead_code)]
    pub user: String,
    pub password: Secret,
}

const PREFIX: &str = "filemanager-rust:";

/// The Credential Manager name for an address. It holds no password.
pub fn target_name(uri: &RemoteUri) -> String {
    let user = uri.user.as_deref().unwrap_or("");
    format!(
        "{PREFIX}{}://{user}@{}:{}",
        uri.scheme.as_str(),
        uri.host,
        uri.port
    )
}

/// Saves or replaces a credential.
// The window only reads saved credentials so far.
#[allow(dead_code)]
pub fn save(target: &str, credential: &StoredCredential) -> Result<(), RemoteError> {
    platform::save(&format!("{PREFIX}{target}"), credential)
}

/// Reads a credential. Returns `None` when there is none.
pub fn load(target: &str) -> Result<Option<StoredCredential>, RemoteError> {
    platform::load(&format!("{PREFIX}{target}"))
}

/// Removes a credential. Removing a missing one is not an error.
// The window only reads saved credentials so far.
#[allow(dead_code)]
pub fn delete(target: &str) -> Result<(), RemoteError> {
    platform::delete(&format!("{PREFIX}{target}"))
}

#[cfg(windows)]
mod platform {
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW, CredWriteW,
    };

    use super::{RemoteError, StoredCredential};
    use crate::remote::creds::Secret;

    /// The largest blob that Windows accepts for a generic credential.
    // The window only reads saved credentials so far.
    #[allow(dead_code)]
    const MAX_BLOB: usize = 2560;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(context: &str) -> RemoteError {
        // SAFETY: GetLastError has no preconditions.
        let code = unsafe { GetLastError() };
        RemoteError::Failed(format!("{context} (Windows error {code})"))
    }

    // The window only reads saved credentials so far.
    #[allow(dead_code)]
    pub fn save(target: &str, credential: &StoredCredential) -> Result<(), RemoteError> {
        let blob = credential.password.expose().as_bytes();
        if blob.len() > MAX_BLOB {
            return Err(RemoteError::Failed(
                "The password is too long to save".into(),
            ));
        }
        let target_w = wide(target);
        let user_w = wide(&credential.user);
        let entry = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_ptr().cast_mut(),
            Comment: ptr::null_mut(),
            LastWritten: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: ptr::null_mut(),
            UserName: user_w.as_ptr().cast_mut(),
        };
        // SAFETY: every pointer in `entry` points to memory that lives until
        // the call returns; CredWriteW copies the data.
        let ok = unsafe { CredWriteW(&entry, 0) };
        if ok == 0 {
            return Err(last_error("Cannot save the password"));
        }
        Ok(())
    }

    pub fn load(target: &str) -> Result<Option<StoredCredential>, RemoteError> {
        let target_w = wide(target);
        let mut found: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target_w` is a valid NUL-terminated string and `found` is
        // written only on success.
        let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            if unsafe { GetLastError() } == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(last_error("Cannot read the saved password"));
        }
        // SAFETY: CredReadW succeeded, so `found` points to a credential that
        // we own until CredFree. The blob and user name are read before freeing.
        let result = unsafe {
            let entry = &*found;
            let blob = if entry.CredentialBlob.is_null() || entry.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize)
                    .to_vec()
            };
            let user = read_wide(entry.UserName);
            CredFree(found.cast());
            (blob, user)
        };
        let text = String::from_utf8(result.0)
            .map_err(|_| RemoteError::Failed("The saved password is not valid text".into()))?;
        Ok(Some(StoredCredential {
            user: result.1,
            password: Secret::new(text),
        }))
    }

    /// Reads a NUL-terminated UTF-16 string. The pointer may be null.
    ///
    /// # Safety
    /// `text` must be null or point to a NUL-terminated UTF-16 string.
    unsafe fn read_wide(text: *const u16) -> String {
        if text.is_null() {
            return String::new();
        }
        let mut len = 0;
        // SAFETY: the caller guarantees a NUL terminator, so the walk stops in bounds.
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` units were just checked to exist before the terminator.
        let units = unsafe { std::slice::from_raw_parts(text, len) };
        String::from_utf16_lossy(units)
    }

    // The window only reads saved credentials so far.
    #[allow(dead_code)]
    pub fn delete(target: &str) -> Result<(), RemoteError> {
        let target_w = wide(target);
        // SAFETY: `target_w` is a valid NUL-terminated string.
        let ok = unsafe {
            windows_sys::Win32::Security::Credentials::CredDeleteW(
                target_w.as_ptr(),
                CRED_TYPE_GENERIC,
                0,
            )
        };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            if unsafe { GetLastError() } == ERROR_NOT_FOUND {
                return Ok(());
            }
            return Err(last_error("Cannot remove the saved password"));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{RemoteError, StoredCredential};

    const MESSAGE: &str = "Saved passwords need the Windows Credential Manager";

    pub fn save(_target: &str, _credential: &StoredCredential) -> Result<(), RemoteError> {
        Err(RemoteError::Unsupported(MESSAGE.into()))
    }

    pub fn load(_target: &str) -> Result<Option<StoredCredential>, RemoteError> {
        Ok(None)
    }

    pub fn delete(_target: &str) -> Result<(), RemoteError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_hides_text() {
        let secret = Secret::new("hunter2".into());
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
    }

    #[test]
    #[cfg(windows)]
    fn save_load_delete_round_trip() {
        // A unique name, so no real entry is touched. The entry is removed at the end.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let target = format!("test-{nonce}://user@localhost:1");
        let credential = StoredCredential {
            user: "user".into(),
            password: Secret::new("pässword-test".into()),
        };
        save(&target, &credential).unwrap();
        let loaded = load(&target);
        let removed = delete(&target);
        removed.unwrap();
        let loaded = loaded.unwrap().unwrap();
        assert_eq!(loaded.user, "user");
        assert_eq!(loaded.password.expose(), "pässword-test");
        assert!(load(&target).unwrap().is_none());
    }
}
