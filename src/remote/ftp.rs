//! FTP and FTPS, using `suppaftp` with rustls for TLS.
//!
//! Plain FTP sends the user name, the password and the data unencrypted. Its
//! backend reports [`Security::Insecure`] so the UI can warn before the
//! connection. FTPS uses explicit TLS on the normal port and checks the server
//! certificate against the Windows trust store.

use std::io::Read;
use std::net::ToSocketAddrs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use suppaftp::list::{File as ListFile, ListParser};
use suppaftp::rustls::ClientConfig;
use suppaftp::rustls::crypto::ring::default_provider;
use suppaftp::rustls::pki_types::{CertificateDer, pem::PemObject};
use suppaftp::{FtpError, FtpStream, RustlsFtpStream};
use suppaftp::{ImplFtpStream, RustlsConnector, TlsStream};

use super::creds::Secret;
use super::uri::{RemoteUri, Scheme};
use super::{
    CancelToken, RemoteBackend, RemoteEntry, RemoteError, RemotePath, Security, copy_with_progress,
    create_local, discard_local,
};

const TIMEOUT: Duration = Duration::from_secs(20);

/// An FTP connection, plain or with TLS.
pub struct FtpBackend<T: TlsStream> {
    stream: ImplFtpStream<T>,
    // Read by `RemoteBackend::security`, which the window does not call yet.
    #[allow(dead_code)]
    security: Security,
}

/// Connects and signs in. `tls` selects FTPS. `ca_file` is an extra PEM
/// certificate file trusted for FTPS, in addition to the Windows store.
pub fn connect(
    uri: &RemoteUri,
    password: Option<&Secret>,
    tls: bool,
    ca_file: Option<&Path>,
) -> Result<Box<dyn RemoteBackend>, RemoteError> {
    let addr = (uri.host.as_str(), uri.port)
        .to_socket_addrs()
        .map_err(|e| RemoteError::Failed(format!("Cannot resolve {}: {e}", uri.host)))?
        .next()
        .ok_or_else(|| RemoteError::Failed(format!("No address found for {}", uri.host)))?;

    // Anonymous login when the address has no user name.
    let user = uri.user.clone().unwrap_or_else(|| "anonymous".to_string());
    let pass = password
        .map(|p| p.expose().to_string())
        .unwrap_or_else(|| "anonymous@".to_string());

    if tls {
        let plain = RustlsFtpStream::connect_timeout(addr, TIMEOUT).map_err(ftp_error)?;
        let mut secure = plain
            .into_secure(RustlsConnector::from(tls_config(ca_file)?), &uri.host)
            .map_err(ftp_error)?;
        secure.login(&user, &pass).map_err(login_error)?;
        Ok(Box::new(FtpBackend {
            stream: secure,
            security: Scheme::Ftps.security(),
        }))
    } else {
        let mut plain = FtpStream::connect_timeout(addr, TIMEOUT).map_err(ftp_error)?;
        plain.login(&user, &pass).map_err(login_error)?;
        Ok(Box::new(FtpBackend {
            stream: plain,
            security: Scheme::Ftp.security(),
        }))
    }
}

fn tls_config(ca_file: Option<&Path>) -> Result<Arc<ClientConfig>, RemoteError> {
    let mut roots = suppaftp::rustls::RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    for cert in loaded.certs {
        // Certificates that fail to parse are skipped; the others still give a trust store.
        let _ = roots.add(cert);
    }
    if let Some(path) = ca_file {
        let pem = std::fs::read(path)?;
        let mut added = 0usize;
        for cert in CertificateDer::pem_slice_iter(&pem) {
            let cert = cert.map_err(|e| {
                RemoteError::Failed(format!("Cannot read the CA file {}: {e}", path.display()))
            })?;
            roots.add(cert).map_err(|e| {
                RemoteError::Failed(format!("The CA file {} is not valid: {e}", path.display()))
            })?;
            added += 1;
        }
        if added == 0 {
            return Err(RemoteError::Failed(format!(
                "The CA file {} has no certificate",
                path.display()
            )));
        }
    }
    if roots.is_empty() {
        return Err(RemoteError::Failed(
            "No trusted certificates were found on this computer".into(),
        ));
    }
    let config = ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| RemoteError::Failed(format!("TLS setup failed: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn ftp_error(error: FtpError) -> RemoteError {
    RemoteError::Failed(format!("FTP error: {error}"))
}

fn login_error(error: FtpError) -> RemoteError {
    RemoteError::Auth(format!("{error}"))
}

/// Lists the parent folder and finds the item. FTP has no direct stat.
fn find_in_parent<T: TlsStream>(
    stream: &mut ImplFtpStream<T>,
    path: &RemotePath,
) -> Result<RemoteEntry, RemoteError> {
    let Some(name) = path.name() else {
        return Ok(RemoteEntry {
            name: "/".into(),
            path: RemotePath::root(),
            is_dir: true,
            is_link: false,
            size: 0,
            modified: None,
        });
    };
    let parent = path.parent().unwrap_or_else(RemotePath::root);
    let entries = list_dir(stream, &parent)?;
    entries
        .into_iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| RemoteError::NotFound(path.to_posix()))
}

/// Lists a folder, using MLSD when the server has it and LIST otherwise.
fn list_dir<T: TlsStream>(
    stream: &mut ImplFtpStream<T>,
    dir: &RemotePath,
) -> Result<Vec<RemoteEntry>, RemoteError> {
    let posix = dir.to_posix();
    let mut entries = Vec::new();
    match stream.mlsd(Some(&posix)) {
        Ok(lines) => {
            for line in lines {
                if let Ok(file) = ListParser::parse_mlsd(&line) {
                    push_entry(&mut entries, dir, &file)?;
                }
            }
        }
        Err(_) => {
            let lines = stream.list(Some(&posix)).map_err(ftp_error)?;
            for line in lines {
                if let Ok(file) = ListFile::try_from(line.as_str()) {
                    push_entry(&mut entries, dir, &file)?;
                }
            }
        }
    }
    Ok(entries)
}

fn push_entry(
    entries: &mut Vec<RemoteEntry>,
    dir: &RemotePath,
    file: &ListFile,
) -> Result<(), RemoteError> {
    let name = file.name().to_string();
    if name == "." || name == ".." || name.is_empty() {
        return Ok(());
    }
    let path = dir.join(&name)?;
    entries.push(RemoteEntry {
        name,
        path,
        is_dir: file.is_directory(),
        is_link: file.is_symlink(),
        size: file.size() as u64,
        modified: Some(file.modified()),
    });
    Ok(())
}

impl<T: TlsStream + Send> RemoteBackend for FtpBackend<T> {
    fn security(&self) -> Security {
        self.security
    }

    fn list(&mut self, dir: &RemotePath) -> Result<Vec<RemoteEntry>, RemoteError> {
        list_dir(&mut self.stream, dir)
    }

    fn stat(&mut self, path: &RemotePath) -> Result<RemoteEntry, RemoteError> {
        find_in_parent(&mut self.stream, path)
    }

    fn download(
        &mut self,
        remote: &RemotePath,
        local: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &CancelToken,
    ) -> Result<u64, RemoteError> {
        let posix = remote.to_posix();
        let mut file = create_local(local)?;
        let mut transfer = match self.stream.retr_as_stream(&posix) {
            Ok(transfer) => transfer,
            Err(error) => {
                drop(file);
                discard_local(local);
                return Err(ftp_error(error));
            }
        };
        let copied =
            copy_with_progress(&mut transfer as &mut dyn Read, &mut file, progress, cancel);
        match copied {
            Ok(total) => {
                transfer
                    .finish()
                    .map_err(ftp_error)
                    .inspect_err(|_| discard_local(local))?;
                Ok(total)
            }
            Err(error) => {
                drop(file);
                discard_local(local);
                let _ = self.stream.abort(transfer);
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
        if find_in_parent(&mut self.stream, remote).is_ok() {
            return Err(RemoteError::AlreadyExists(remote.to_posix()));
        }
        let posix = remote.to_posix();
        let mut source = std::fs::File::open(local)?;
        let mut transfer = self.stream.put_with_stream(&posix).map_err(ftp_error)?;
        let copied = copy_with_progress(&mut source, &mut transfer, progress, cancel);
        match copied {
            Ok(total) => {
                transfer.finish().map_err(ftp_error)?;
                Ok(total)
            }
            Err(error) => {
                let _ = self.stream.abort(transfer);
                let _ = self.stream.rm(&posix);
                Err(error)
            }
        }
    }

    fn make_dir(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        self.stream.mkdir(path.to_posix()).map_err(ftp_error)
    }

    fn rename(&mut self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
        if find_in_parent(&mut self.stream, to).is_ok() {
            return Err(RemoteError::AlreadyExists(to.to_posix()));
        }
        self.stream
            .rename(from.to_posix(), to.to_posix())
            .map_err(ftp_error)
    }

    fn delete(&mut self, path: &RemotePath) -> Result<(), RemoteError> {
        let entry = find_in_parent(&mut self.stream, path)?;
        let posix = path.to_posix();
        if entry.is_dir && !entry.is_link {
            self.stream.rmdir(&posix).map_err(ftp_error)
        } else {
            self.stream.rm(&posix).map_err(ftp_error)
        }
    }
}

#[cfg(test)]
mod integration_tests {
    //! Needs a real FTP server on 127.0.0.1:2121 with user `user` / password `pass`
    //! and full permissions on its root. Run with `cargo test ftp -- --ignored`.
    use super::*;
    use crate::remote::uri;

    #[test]
    #[ignore]
    fn plain_ftp_round_trip() {
        let parsed = uri::parse("ftp://user:pass@127.0.0.1:2121/").unwrap();
        let password = parsed.password.clone();
        let base = parsed.uri.clone();
        let mut backend = connect(&base, password.as_ref(), false, None).expect("connect");
        assert_eq!(backend.security(), Security::Insecure);

        let at = |p: &str| RemotePath::parse(&format!("/ftp_itest/{p}")).unwrap();
        let cancel = CancelToken::new();
        let mut noop = |_: u64| {};

        // Clean up any leftover from an earlier run.
        let _ = backend
            .stat(&at(""))
            .and_then(|_| crate::remote::delete_tree(backend.as_mut(), &at(""), &cancel));
        backend.make_dir(&at("")).expect("make test folder");

        // Make a folder.
        backend.make_dir(&at("dir")).expect("make_dir");
        let entries = backend.list(&at("")).expect("list");
        let dir = entries
            .iter()
            .find(|e| e.name == "dir")
            .expect("dir listed");
        assert!(dir.is_dir);

        // Upload.
        let local_src = std::env::temp_dir().join("ftp_itest_src.txt");
        std::fs::write(&local_src, b"hello from upload").unwrap();
        let n = backend
            .upload(&local_src, &at("up.txt"), &mut noop, &cancel)
            .expect("upload");
        assert_eq!(n, 17);
        assert!(matches!(
            backend.upload(&local_src, &at("up.txt"), &mut noop, &cancel),
            Err(RemoteError::AlreadyExists(_))
        ));

        // Stat and list.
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
        assert!(names.contains(&"up.txt".to_string()) && names.contains(&"dir".to_string()));

        // Download.
        let local_dst = std::env::temp_dir().join("ftp_itest_dst.txt");
        let _ = std::fs::remove_file(&local_dst);
        let got = backend
            .download(&at("up.txt"), &local_dst, &mut noop, &cancel)
            .expect("download");
        assert_eq!(got, 17);
        assert_eq!(std::fs::read(&local_dst).unwrap(), b"hello from upload");

        // Rename, then delete.
        backend
            .rename(&at("up.txt"), &at("renamed.txt"))
            .expect("rename");
        assert!(backend.stat(&at("up.txt")).is_err());
        assert!(backend.stat(&at("renamed.txt")).is_ok());
        backend.delete(&at("renamed.txt")).expect("delete file");
        backend.delete(&at("dir")).expect("delete folder");

        // Remove the temp area and the local files.
        crate::remote::delete_tree(backend.as_mut(), &at(""), &cancel).expect("cleanup");
        assert!(backend.list(&at("")).is_err());
        let _ = std::fs::remove_file(&local_src);
        let _ = std::fs::remove_file(&local_dst);
    }
}

#[cfg(test)]
mod ftps_integration_tests {
    //! Needs an FTPS server on 127.0.0.1:2990 with user `test` / password `test`
    //! and a certificate signed by the CA file named by `FM_FTPS_TEST_CA`.
    //! Run with `cargo test ftps -- --ignored`.
    use super::*;
    use crate::remote::uri;

    fn ca_path() -> Option<std::path::PathBuf> {
        std::env::var_os("FM_FTPS_TEST_CA").map(Into::into)
    }

    #[test]
    #[ignore]
    fn ftps_round_trip_with_ca_file() {
        let Some(ca) = ca_path() else {
            eprintln!("skipped: set FM_FTPS_TEST_CA to the CA certificate of the test server");
            return;
        };
        let parsed = uri::parse("ftps://test:test@127.0.0.1:2990/").unwrap();
        let password = parsed.password.clone();
        let base = parsed.uri.clone();
        let mut backend = connect(&base, password.as_ref(), true, Some(&ca)).expect("connect");
        assert_eq!(backend.security(), Security::Verified);

        let at = |p: &str| RemotePath::parse(&format!("/ftps_itest/{p}")).unwrap();
        let cancel = CancelToken::new();
        let mut noop = |_: u64| {};

        // Clean up any leftover from an earlier run.
        if backend.stat(&at("")).is_ok() {
            crate::remote::delete_tree(backend.as_mut(), &at(""), &cancel).expect("pre-clean");
        }
        backend.make_dir(&at("")).expect("make test folder");

        // List.
        assert!(backend.list(&at("")).expect("list").is_empty());

        // Upload.
        let local_src = std::env::temp_dir().join("ftps_itest_src.txt");
        std::fs::write(&local_src, b"hello over tls").unwrap();
        assert_eq!(
            backend
                .upload(&local_src, &at("up.txt"), &mut noop, &cancel)
                .expect("upload"),
            14
        );
        let names: Vec<String> = backend
            .list(&at(""))
            .expect("list after upload")
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, vec!["up.txt".to_string()]);

        // Download.
        let local_dst = std::env::temp_dir().join("ftps_itest_dst.txt");
        let _ = std::fs::remove_file(&local_dst);
        assert_eq!(
            backend
                .download(&at("up.txt"), &local_dst, &mut noop, &cancel)
                .expect("download"),
            14
        );
        assert_eq!(std::fs::read(&local_dst).unwrap(), b"hello over tls");

        // Delete, then clean up the test folder.
        backend.delete(&at("up.txt")).expect("delete");
        assert!(backend.list(&at("")).expect("list after delete").is_empty());
        crate::remote::delete_tree(backend.as_mut(), &at(""), &cancel).expect("cleanup");
        let _ = std::fs::remove_file(&local_src);
        let _ = std::fs::remove_file(&local_dst);
    }

    #[test]
    #[ignore]
    fn ftps_refuses_untrusted_certificate_without_ca_file() {
        let parsed = uri::parse("ftps://test:test@127.0.0.1:2990/").unwrap();
        let password = parsed.password.clone();
        let result = connect(&parsed.uri, password.as_ref(), true, None);
        assert!(
            result.is_err(),
            "a self-signed certificate must not be trusted"
        );
    }
}
