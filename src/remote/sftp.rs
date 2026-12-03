//! SFTP over SSH, using the pure Rust `russh` and `russh-sftp` crates.
//!
//! The server key is checked against the known hosts file before the
//! password is sent. An unknown key ends the connection with
//! [`RemoteError::UnknownHostKey`], so the caller can show the fingerprint and,
//! on consent, call [`trust_host_key`] and connect again. A changed key is
//! refused. Only Ed25519, ECDSA and RSA keys in the known hosts file match.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::Disconnect;
use russh::client::AuthResult;
use russh::client::{self, Handle};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::known_hosts;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::StatusCode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::creds::Secret;
use super::{
    CHUNK_SIZE, CancelToken, RemoteBackend, RemoteEntry, RemoteError, RemotePath, Security,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(120);

/// Where to connect and as whom.
#[derive(Clone, Debug)]
pub struct SftpTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
}

/// A server key that the known hosts file does not have. The user confirms
/// the fingerprint before it is trusted.
#[derive(Clone, Debug)]
pub struct HostKeyInfo {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    /// The SHA-256 fingerprint, as `SHA256:...`.
    pub fingerprint: String,
    // Needed by `trust_host_key`; the window cannot accept new host keys yet.
    #[allow(dead_code)]
    key: PublicKey,
}

impl HostKeyInfo {
    fn new(host: &str, port: u16, key: &PublicKey) -> Self {
        Self {
            host: host.to_string(),
            port,
            algorithm: key.algorithm().to_string(),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            key: key.clone(),
        }
    }
}

/// Records a confirmed key in the known hosts file. Only call this after the
/// user has accepted the fingerprint.
// The window cannot accept new host keys yet.
#[allow(dead_code)]
pub fn trust_host_key(info: &HostKeyInfo, known_hosts_file: &Path) -> Result<(), RemoteError> {
    known_hosts::learn_known_hosts_path(&info.host, info.port, &info.key, known_hosts_file)
        .map_err(|e| RemoteError::Failed(format!("Cannot update the known hosts file: {e}")))
}

#[derive(Debug, PartialEq, Eq)]
enum KeyStatus {
    Known,
    Unknown,
    Changed,
}

/// Compares a server key with the known hosts file. A host that has a different
/// key recorded counts as changed, even when the key type differs.
fn key_status(
    path: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Result<KeyStatus, RemoteError> {
    let recorded = known_hosts::known_host_keys_path(host, port, path)
        .map_err(|e| RemoteError::Failed(format!("Cannot read the known hosts file: {e}")))?;
    if recorded.iter().any(|(_, known)| known == key) {
        Ok(KeyStatus::Known)
    } else if recorded.is_empty() {
        Ok(KeyStatus::Unknown)
    } else {
        Ok(KeyStatus::Changed)
    }
}

#[derive(Debug)]
enum Verdict {
    Unknown(PublicKey),
    Changed,
    Refused,
}

struct Verifier {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    verdict: Arc<Mutex<Option<Verdict>>>,
}

impl Verifier {
    fn record(&self, verdict: Verdict) {
        if let Ok(mut slot) = self.verdict.lock() {
            *slot = Some(verdict);
        }
    }
}

impl client::Handler for Verifier {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Certificates are not supported, so they are refused.
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_key else {
            self.record(Verdict::Refused);
            return Ok(false);
        };
        match key_status(&self.known_hosts, &self.host, self.port, key) {
            Ok(KeyStatus::Known) => Ok(true),
            Ok(KeyStatus::Unknown) => {
                self.record(Verdict::Unknown(key.clone()));
                Ok(false)
            }
            Ok(KeyStatus::Changed) => {
                self.record(Verdict::Changed);
                Ok(false)
            }
            Err(_) => {
                self.record(Verdict::Refused);
                Ok(false)
            }
        }
    }
}

/// An open SFTP session. Calls block until the server answers.
pub struct SftpBackend {
    runtime: tokio::runtime::Runtime,
    sftp: SftpSession,
    handle: Handle<Verifier>,
}

/// The Windows OpenSSH agent pipe.
const AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Signs in with the keys of the SSH agent. False when there is no agent or no
/// key is accepted.
async fn try_agent(handle: &mut Handle<Verifier>, user: &str) -> bool {
    let Ok(mut agent) = AgentClient::connect_named_pipe(AGENT_PIPE).await else {
        return false;
    };
    let Ok(identities) = agent.request_identities().await else {
        return false;
    };
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let hash = handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten();
        if let Ok(AuthResult::Success) = handle
            .authenticate_publickey_with(user.to_string(), key, hash, &mut agent)
            .await
        {
            return true;
        }
    }
    false
}

/// Signs in with the default key files of `key_dir` that have no passphrase.
async fn try_key_files(handle: &mut Handle<Verifier>, user: &str, key_dir: &Path) -> bool {
    for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let Ok(key) = russh::keys::load_secret_key(key_dir.join(name), None) else {
            continue;
        };
        let hash = handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten();
        let with_hash = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        if let Ok(AuthResult::Success) = handle
            .authenticate_publickey(user.to_string(), with_hash)
            .await
        {
            return true;
        }
    }
    false
}

impl SftpBackend {
    /// Connects, checks the host key and signs in with a password.
    /// `key_dir` is searched for default key files. `None` means `~/.ssh`.
    pub fn connect(
        target: &SftpTarget,
        password: Option<&Secret>,
        known_hosts_file: &Path,
        key_dir: Option<&Path>,
    ) -> Result<Self, RemoteError> {
        let key_dir = match key_dir {
            Some(dir) => dir.to_path_buf(),
            None => dirs::home_dir()
                .map(|home| home.join(".ssh"))
                .unwrap_or_default(),
        };
        // Two worker threads keep the connection alive between calls.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| RemoteError::Failed(format!("Cannot start the network runtime: {e}")))?;

        let verdict = Arc::new(Mutex::new(None));
        let verifier = Verifier {
            host: target.host.clone(),
            port: target.port,
            known_hosts: known_hosts_file.to_path_buf(),
            verdict: Arc::clone(&verdict),
        };
        let config = Arc::new(client::Config {
            inactivity_timeout: Some(INACTIVITY_TIMEOUT),
            ..Default::default()
        });

        let outcome: Result<(Handle<Verifier>, SftpSession), RemoteError> =
            runtime.block_on(async {
                let connected = tokio::time::timeout(
                    CONNECT_TIMEOUT,
                    client::connect(config, (target.host.as_str(), target.port), verifier),
                )
                .await;
                let mut handle = match connected {
                    Ok(Ok(handle)) => handle,
                    Ok(Err(error)) => return Err(map_connect_error(error, target, &verdict)),
                    Err(_) => {
                        return Err(RemoteError::Failed(
                            "The server did not answer in time".into(),
                        ));
                    }
                };

                // Methods in order: the URI or saved password, the SSH agent,
                // then unencrypted default key files.
                let mut signed_in = false;
                if let Some(secret) = password {
                    let auth = handle
                        .authenticate_password(target.user.clone(), secret.expose().to_string())
                        .await
                        .map_err(|e| RemoteError::Failed(format!("Sign-in failed: {e}")))?;
                    signed_in = matches!(auth, AuthResult::Success);
                }
                if !signed_in {
                    signed_in = try_agent(&mut handle, &target.user).await;
                }
                if !signed_in {
                    signed_in = try_key_files(&mut handle, &target.user, &key_dir).await;
                }
                if !signed_in {
                    return Err(RemoteError::Auth(
                        "the server refused every sign-in method offered".into(),
                    ));
                }

                let channel = handle
                    .channel_open_session()
                    .await
                    .map_err(|e| RemoteError::Failed(format!("Cannot open a session: {e}")))?;
                channel
                    .request_subsystem(true, "sftp")
                    .await
                    .map_err(|e| RemoteError::Failed(format!("The server has no SFTP: {e}")))?;
                let sftp = SftpSession::new(channel.into_stream())
                    .await
                    .map_err(|e| RemoteError::Failed(format!("SFTP setup failed: {e}")))?;
                Ok((handle, sftp))
            });

        let (handle, sftp) = outcome?;
        Ok(Self {
            runtime,
            sftp,
            handle,
        })
    }

    fn block<T>(
        &self,
        future: impl std::future::Future<Output = Result<T, RemoteError>>,
    ) -> Result<T, RemoteError> {
        self.runtime.block_on(future)
    }
}

/// Turns a failed connect into a host key result when the verifier refused the key.
fn map_connect_error(
    error: russh::Error,
    target: &SftpTarget,
    verdict: &Mutex<Option<Verdict>>,
) -> RemoteError {
    let taken = verdict.lock().ok().and_then(|mut slot| slot.take());
    match taken {
        Some(Verdict::Unknown(key)) => {
            RemoteError::UnknownHostKey(Box::new(HostKeyInfo::new(&target.host, target.port, &key)))
        }
        Some(Verdict::Changed) => RemoteError::HostKeyChanged {
            host: target.host.clone(),
            port: target.port,
        },
        Some(Verdict::Refused) => RemoteError::Auth(
            "the server key could not be checked against the known hosts file".into(),
        ),
        None => RemoteError::Failed(format!("Cannot connect: {error}")),
    }
}

fn map_sftp(error: SftpError, path: &str) -> RemoteError {
    match error {
        SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile => {
            RemoteError::NotFound(path.to_string())
        }
        SftpError::Status(status) if status.status_code == StatusCode::PermissionDenied => {
            RemoteError::Auth(format!("Permission denied: {path}"))
        }
        other => RemoteError::Failed(other.to_string()),
    }
}

fn entry_from(
    name: String,
    path: RemotePath,
    meta: &russh_sftp::client::fs::Metadata,
) -> RemoteEntry {
    RemoteEntry {
        name,
        path,
        is_dir: meta.is_dir(),
        is_link: meta.is_symlink(),
        size: meta.len(),
        modified: meta.modified().ok(),
    }
}

impl Drop for SftpBackend {
    fn drop(&mut self) {
        let handle = &self.handle;
        let _ = self
            .runtime
            .block_on(async { handle.disconnect(Disconnect::ByApplication, "", "en").await });
    }
}

impl RemoteBackend for SftpBackend {
    fn security(&self) -> Security {
        Security::Verified
    }

    fn list(&mut self, dir: &RemotePath) -> Result<Vec<RemoteEntry>, RemoteError> {
        let posix = dir.to_posix();
        let sftp = &self.sftp;
        self.block(async {
            let read = sftp
                .read_dir(posix.clone())
                .await
                .map_err(|e| map_sftp(e, &posix))?;
            let mut entries = Vec::new();
            for item in read {
                let name = item.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let path = dir.join(&name)?;
                entries.push(entry_from(name, path, &item.metadata()));
            }
            Ok(entries)
        })
    }

    fn stat(&mut self, path: &RemotePath) -> Result<RemoteEntry, RemoteError> {
        let posix = path.to_posix();
        let sftp = &self.sftp;
        let path = path.clone();
        self.block(async {
            let meta = sftp
                .symlink_metadata(posix.clone())
                .await
                .map_err(|e| map_sftp(e, &posix))?;
            let name = path.name().unwrap_or("/").to_string();
            Ok(entry_from(name, path, &meta))
        })
    }

    fn download(
        &mut self,
        remote: &RemotePath,
        local: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError> {
        let posix = remote.to_posix();
        let sftp = &self.sftp;
        let mut file = super::create_local(local)?;
        let result = self.runtime.block_on(async {
            let mut source = sftp
                .open(posix.clone())
                .await
                .map_err(|e| map_sftp(e, &posix))?;
            let mut buffer = vec![0u8; CHUNK_SIZE];
            let mut total = 0u64;
            loop {
                if cancel.is_cancelled() {
                    return Err(RemoteError::Cancelled);
                }
                let read = source
                    .read(&mut buffer)
                    .await
                    .map_err(|e| RemoteError::Failed(e.to_string()))?;
                if read == 0 {
                    break;
                }
                std::io::Write::write_all(&mut file, &buffer[..read])?;
                total += read as u64;
                progress(total);
            }
            Ok(total)
        });
        if result.is_err() {
            drop(file);
            super::discard_local(local);
        }
        result
    }

    fn upload(
        &mut self,
        local: &Path,
        remote: &RemotePath,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError> {
        let posix = remote.to_posix();
        let mut source = std::fs::File::open(local)?;
        let sftp = &self.sftp;
        self.block(async {
            if sftp
                .try_exists(posix.clone())
                .await
                .map_err(|e| map_sftp(e, &posix))?
            {
                return Err(RemoteError::AlreadyExists(posix.clone()));
            }
            let mut target = sftp
                .create(posix.clone())
                .await
                .map_err(|e| map_sftp(e, &posix))?;
            let mut buffer = vec![0u8; CHUNK_SIZE];
            let mut total = 0u64;
            let outcome: Result<(), RemoteError> = async {
                loop {
                    if cancel.is_cancelled() {
                        return Err(RemoteError::Cancelled);
                    }
                    let read = std::io::Read::read(&mut source, &mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    target
                        .write_all(&buffer[..read])
                        .await
                        .map_err(|e| RemoteError::Failed(e.to_string()))?;
                    total += read as u64;
                    progress(total);
                }
                target
                    .shutdown()
                    .await
                    .map_err(|e| RemoteError::Failed(e.to_string()))?;
                Ok(())
            }
            .await;
            match outcome {
                Ok(()) => Ok(total),
                Err(error) => {
                    // Remove the partial remote file. Its removal may fail; the original error is kept.
                    let _ = sftp.remove_file(posix.clone()).await;
                    Err(error)
                }
            }
        })
    }

    fn make_dir(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        let posix = path.to_posix();
        let sftp = &self.sftp;
        self.block(async {
            sftp.create_dir(posix.clone())
                .await
                .map_err(|e| map_sftp(e, &posix))
        })
    }

    fn rename(&mut self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        let from_posix = from.to_posix();
        let to_posix = to.to_posix();
        let sftp = &self.sftp;
        self.block(async {
            if sftp
                .try_exists(to_posix.clone())
                .await
                .map_err(|e| map_sftp(e, &to_posix))?
            {
                return Err(RemoteError::AlreadyExists(to_posix.clone()));
            }
            sftp.rename(from_posix.clone(), to_posix.clone())
                .await
                .map_err(|e| map_sftp(e, &from_posix))
        })
    }

    fn delete(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        let entry = self.stat(path)?;
        let posix = path.to_posix();
        let sftp = &self.sftp;
        self.block(async {
            if entry.is_dir && !entry.is_link {
                sftp.remove_dir(posix.clone())
                    .await
                    .map_err(|e| map_sftp(e, &posix))
            } else {
                sftp.remove_file(posix.clone())
                    .await
                    .map_err(|e| map_sftp(e, &posix))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two public keys of a well-known host, used only as test data.
    const ED25519: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const ECDSA: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEmKSENjQEezOmxkZMy7opKgwFB9nkt5YRrYMjNuG5N87uRgg6CLrbo5wAdT/y6v0mKV0U2w0WZ2YB/++Tpockg=";

    #[test]
    fn unknown_key_is_trusted_then_known_and_changed_key_is_refused() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("fm-known-hosts-{nonce}"));
        let key: PublicKey = ED25519.parse().unwrap();

        assert_eq!(
            key_status(&path, "example.test", 22, &key).unwrap(),
            KeyStatus::Unknown
        );
        let info = HostKeyInfo::new("example.test", 22, &key);
        assert!(info.fingerprint.starts_with("SHA256:"));
        trust_host_key(&info, &path).unwrap();
        assert_eq!(
            key_status(&path, "example.test", 22, &key).unwrap(),
            KeyStatus::Known
        );

        let other: PublicKey = ECDSA.parse().unwrap();
        assert_eq!(
            key_status(&path, "example.test", 22, &other).unwrap(),
            KeyStatus::Changed
        );
        // Another port has no record, so its key counts as unknown.
        assert_eq!(
            key_status(&path, "example.test", 2222, &other).unwrap(),
            KeyStatus::Unknown
        );
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod integration_tests {
    //! Needs an SSH server on 127.0.0.1:2222 with user `test` / password `test`,
    //! an SFTP subsystem rooted at a scratch folder, and the public key of the
    //! file named by `FM_SFTP_TEST_KEY` in its authorized keys (the key-auth
    //! test only). Run with `cargo test sftp -- --ignored`.
    use super::*;
    use crate::remote::{self, ConnectOptions};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A temp folder that is removed when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!("fm-sftp-{tag}-{nanos}"));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Connects with a known hosts file. An unknown server key is trusted
    /// first, the way the UI does after the user accepts the fingerprint.
    fn connect_trusted(
        url: &str,
        known_hosts: &Path,
        key_dir: Option<PathBuf>,
    ) -> Result<Box<dyn RemoteBackend>, RemoteError> {
        let parsed = crate::remote::uri::parse(url).unwrap();
        let options = ConnectOptions {
            known_hosts: known_hosts.to_path_buf(),
            use_saved_credentials: false,
            key_dir,
            ca_file: None,
        };
        match remote::connect(&parsed, &options) {
            Err(RemoteError::UnknownHostKey(info)) => {
                trust_host_key(&info, known_hosts).expect("trust host key");
                remote::connect(&parsed, &options)
            }
            other => other,
        }
    }

    #[test]
    #[ignore]
    fn sftp_round_trip_with_password() {
        let dir = TempDir::new("pw");
        let known = dir.path().join("known_hosts");
        let mut backend =
            connect_trusted("sftp://test:test@127.0.0.1:2222/", &known, None).expect("connect");
        assert_eq!(backend.security(), Security::Verified);

        let at = |p: &str| RemotePath::parse(&format!("/sftp_itest/{p}")).unwrap();
        let cancel = CancelToken::new();
        let mut noop = |_: u64| {};

        // Clean up any leftover from an earlier run.
        if backend.stat(&at("")).is_ok() {
            remote::delete_tree(backend.as_mut(), &at(""), &cancel).expect("pre-clean");
        }
        backend.make_dir(&at("")).expect("make test folder");

        // Make a folder and list it.
        backend.make_dir(&at("dir")).expect("make_dir");
        let entries = backend.list(&at("")).expect("list");
        assert!(entries.iter().any(|e| e.name == "dir" && e.is_dir));

        // Upload, then refuse to overwrite.
        let src = dir.path().join("src.txt");
        std::fs::write(&src, b"hello from upload").unwrap();
        assert_eq!(
            backend
                .upload(&src, &at("up.txt"), &mut noop, &cancel)
                .expect("upload"),
            17
        );
        assert!(matches!(
            backend.upload(&src, &at("up.txt"), &mut noop, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        // Stat.
        let st = backend.stat(&at("up.txt")).expect("stat");
        assert!(!st.is_dir);
        assert_eq!(st.size, 17);
        assert!(matches!(
            backend.stat(&at("missing.txt")),
            Err(RemoteError::NotFound(_))
        ));
        let names: Vec<String> = backend
            .list(&at(""))
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert!(names.contains(&"up.txt".to_string()));

        // Download, then refuse to overwrite the local file.
        let dst = dir.path().join("dst.txt");
        assert_eq!(
            backend
                .download(&at("up.txt"), &dst, &mut noop, &cancel)
                .expect("download"),
            17
        );
        assert_eq!(std::fs::read(&dst).unwrap(), b"hello from upload");
        assert!(matches!(
            backend.download(&at("up.txt"), &dst, &mut noop, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        // Rename: onto an existing name is refused, then it works.
        assert!(matches!(
            backend.rename(&at("up.txt"), &at("dir")),
            Err(RemoteError::AlreadyExists(_))
        ));
        backend
            .rename(&at("up.txt"), &at("renamed.txt"))
            .expect("rename");
        assert!(backend.stat(&at("up.txt")).is_err());
        assert!(backend.stat(&at("renamed.txt")).is_ok());

        // Delete a file and an empty folder, then the whole test folder.
        backend.delete(&at("renamed.txt")).expect("delete file");
        backend.delete(&at("dir")).expect("delete folder");
        remote::delete_tree(backend.as_mut(), &at(""), &cancel).expect("cleanup");
        assert!(matches!(
            backend.stat(&at("")),
            Err(RemoteError::NotFound(_))
        ));
    }

    #[test]
    #[ignore]
    fn sftp_key_auth_from_key_dir() {
        let Some(key_source) = std::env::var_os("FM_SFTP_TEST_KEY") else {
            eprintln!(
                "skipped: set FM_SFTP_TEST_KEY to an unencrypted ed25519 key the test server accepts"
            );
            return;
        };
        let dir = TempDir::new("key");
        let known = dir.path().join("known_hosts");

        // A temp key folder holding a copy of the test key. The real ~/.ssh is not used.
        let keys = dir.path().join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::copy(&key_source, keys.join("id_ed25519")).unwrap();
        let mut backend = connect_trusted("sftp://test@127.0.0.1:2222/", &known, Some(keys))
            .expect("key sign-in");
        assert!(backend.list(&RemotePath::root()).is_ok());

        // An empty key folder offers no method, so sign-in fails.
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let result = connect_trusted("sftp://test@127.0.0.1:2222/", &known, Some(empty));
        assert!(matches!(result, Err(RemoteError::Auth(_))));
    }
}
