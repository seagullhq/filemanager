//! Parsing of `sftp://`, `ftp://`, `ftps://` and `smb://` addresses.
//!
//! A password in the address is returned apart from the rest, as a
//! [`Secret`]. [`RemoteUri`] has no field for it and its `Display` leaves
//! it out. Error messages never repeat the address.

use std::fmt;

use super::creds::Secret;
use super::{RemotePath, Security};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Sftp,
    /// Plain FTP. Everything, including the password, goes over the network unencrypted.
    Ftp,
    /// FTP with TLS (explicit, on the normal control port).
    Ftps,
    Smb,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sftp => "sftp",
            Self::Ftp => "ftp",
            Self::Ftps => "ftps",
            Self::Smb => "smb",
        }
    }

    /// The port used when the address has none. SMB uses the Windows networking stack and has no port here.
    pub fn default_port(self) -> u16 {
        match self {
            Self::Sftp => 22,
            Self::Ftp | Self::Ftps => 21,
            Self::Smb => 445,
        }
    }

    /// The protection the protocol gives before any server check.
    pub fn security(self) -> Security {
        match self {
            Self::Sftp | Self::Ftps => Security::Verified,
            Self::Smb => Security::OsManaged,
            Self::Ftp => Security::Insecure,
        }
    }
}

/// An address without its password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteUri {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    /// For SMB the first segment is the share.
    pub path: RemotePath,
}

impl RemoteUri {
    /// Whether the port is the default one for the scheme.
    pub fn has_default_port(&self) -> bool {
        self.port == self.scheme.default_port()
    }
}

impl fmt::Display for RemoteUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://", self.scheme.as_str())?;
        if let Some(user) = &self.user {
            write!(f, "{}@", user)?;
        }
        if self.host.contains(':') {
            write!(f, "[{}]", self.host)?;
        } else {
            write!(f, "{}", self.host)?;
        }
        if !self.has_default_port() {
            write!(f, ":{}", self.port)?;
        }
        if !self.path.is_root() {
            write!(f, "{}", self.path.to_posix())?;
        }
        Ok(())
    }
}

/// An address and the password it carried, if any.
#[derive(Clone, Debug)]
pub struct ParsedUri {
    pub uri: RemoteUri,
    pub password: Option<Secret>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UriError {
    MissingScheme,
    UnsupportedScheme,
    MissingHost,
    InvalidPort,
    InvalidEncoding,
    MissingShare,
    InvalidPath,
}

impl fmt::Display for UriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::MissingScheme => "The address needs a scheme such as sftp://",
            Self::UnsupportedScheme => "The scheme is not supported. Use sftp, ftp, ftps or smb",
            Self::MissingHost => "The address needs a host name",
            Self::InvalidPort => "The port is not a number between 1 and 65535",
            Self::InvalidEncoding => "The address contains a bad percent escape",
            Self::MissingShare => "An SMB address needs a share, as in smb://server/share",
            Self::InvalidPath => "The path is not valid",
        };
        f.write_str(text)
    }
}

impl std::error::Error for UriError {}

/// Parses an address. The text is not kept, so a parse error cannot leak it.
pub fn parse(input: &str) -> Result<ParsedUri, UriError> {
    let (scheme_text, rest) = input.split_once("://").ok_or(UriError::MissingScheme)?;
    let scheme = match scheme_text.to_ascii_lowercase().as_str() {
        "sftp" => Scheme::Sftp,
        "ftp" => Scheme::Ftp,
        "ftps" => Scheme::Ftps,
        "smb" => Scheme::Smb,
        _ => return Err(UriError::UnsupportedScheme),
    };

    // The authority ends at the first slash. Query and fragment are not used.
    let (authority, path_text) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    let path_text = path_text.split(['?', '#']).next().unwrap_or("");

    // The user information ends at the last @, so a password may contain one.
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(index) => (Some(&authority[..index]), &authority[index + 1..]),
        None => (None, authority),
    };

    let (user, password) = match userinfo {
        Some(info) => match info.split_once(':') {
            Some((user, pass)) => (
                Some(percent_decode(user)?),
                Some(Secret::new(percent_decode(pass)?)),
            ),
            None => (Some(percent_decode(info)?), None),
        },
        None => (None, None),
    };
    let user = user.filter(|u| !u.is_empty());

    let (host, port_text) = if let Some(bracketed) = hostport.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']').ok_or(UriError::MissingHost)?;
        let port = match after.strip_prefix(':') {
            Some(port) => Some(port),
            None if after.is_empty() => None,
            None => return Err(UriError::InvalidPort),
        };
        (host.to_string(), port)
    } else {
        match hostport.split_once(':') {
            Some((host, port)) => (host.to_string(), Some(port)),
            None => (hostport.to_string(), None),
        }
    };

    if host.is_empty() {
        return Err(UriError::MissingHost);
    }
    let port = match port_text {
        Some(text) => match text.parse::<u16>() {
            Ok(port) if port != 0 => port,
            _ => return Err(UriError::InvalidPort),
        },
        None => scheme.default_port(),
    };

    let path = match scheme {
        Scheme::Smb => {
            let decoded = percent_decode(path_text)?;
            let path = RemotePath::parse(&decoded).map_err(|_| UriError::InvalidPath)?;
            if path.is_root() {
                return Err(UriError::MissingShare);
            }
            path
        }
        _ => {
            let decoded = percent_decode(path_text)?;
            RemotePath::parse(&decoded).map_err(|_| UriError::InvalidPath)?
        }
    };

    Ok(ParsedUri {
        uri: RemoteUri {
            scheme,
            host,
            port,
            user,
            path,
        },
        password,
    })
}

/// Decodes `%XX` escapes. A `+` stays a plus sign.
fn percent_decode(text: &str) -> Result<String, UriError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            let high = bytes.get(index + 1).and_then(|b| hex_value(*b));
            let low = bytes.get(index + 2).and_then(|b| hex_value(*b));
            match (high, low) {
                (Some(h), Some(l)) => out.push(h * 16 + l),
                _ => return Err(UriError::InvalidEncoding),
            }
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| UriError::InvalidEncoding)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sftp_with_user_and_default_port() {
        let parsed = parse("sftp://alice@example.test/home/alice/a%20b").unwrap();
        assert_eq!(parsed.uri.scheme, Scheme::Sftp);
        assert_eq!(parsed.uri.host, "example.test");
        assert_eq!(parsed.uri.port, 22);
        assert_eq!(parsed.uri.user.as_deref(), Some("alice"));
        assert_eq!(parsed.uri.path.to_posix(), "/home/alice/a b");
        assert!(parsed.password.is_none());
    }

    #[test]
    fn password_is_split_off_and_never_displayed() {
        let parsed = parse("ftp://bob:s3%40cret@files.test:2121/pub").unwrap();
        assert_eq!(parsed.uri.port, 2121);
        let shown = parsed.uri.to_string();
        assert_eq!(shown, "ftp://bob@files.test:2121/pub");
        assert!(!shown.contains("s3"));
        let password = parsed.password.clone().unwrap();
        assert_eq!(password.expose(), "s3@cret");
        assert!(!format!("{password:?}").contains("s3"));
        assert!(!format!("{parsed:?}").contains("s3@cret"));
    }

    #[test]
    fn password_may_contain_raw_at_sign() {
        let parsed = parse("sftp://u:p@ss@host/").unwrap();
        assert_eq!(parsed.uri.host, "host");
        assert_eq!(parsed.password.unwrap().expose(), "p@ss");
    }

    #[test]
    fn ipv6_host_and_port() {
        let parsed = parse("sftp://u@[2001:db8::1]:2222/x").unwrap();
        assert_eq!(parsed.uri.host, "2001:db8::1");
        assert_eq!(parsed.uri.port, 2222);
        assert_eq!(parsed.uri.to_string(), "sftp://u@[2001:db8::1]:2222/x");
    }

    #[test]
    fn smb_needs_share_and_maps_path() {
        let parsed = parse("SMB://nas/Media/films/2020").unwrap();
        assert_eq!(parsed.uri.scheme, Scheme::Smb);
        assert_eq!(parsed.uri.path.segments(), &["Media", "films", "2020"]);
        assert_eq!(parse("smb://nas").unwrap_err(), UriError::MissingShare);
        assert_eq!(parse("smb://nas/").unwrap_err(), UriError::MissingShare);
    }

    #[test]
    fn ftp_is_insecure_and_ftps_is_verified() {
        assert_eq!(Scheme::Ftp.security(), Security::Insecure);
        assert_eq!(Scheme::Ftps.security(), Security::Verified);
        assert_eq!(Scheme::Sftp.security(), Security::Verified);
    }

    #[test]
    fn rejects_bad_input_without_echoing_it() {
        assert_eq!(
            parse("example.test/x").unwrap_err(),
            UriError::MissingScheme
        );
        assert_eq!(parse("http://x/").unwrap_err(), UriError::UnsupportedScheme);
        assert_eq!(parse("sftp:///x").unwrap_err(), UriError::MissingHost);
        assert_eq!(parse("sftp://h:0/").unwrap_err(), UriError::InvalidPort);
        assert_eq!(parse("sftp://h:99999/").unwrap_err(), UriError::InvalidPort);
        assert_eq!(
            parse("sftp://u:p%zz@h/").unwrap_err(),
            UriError::InvalidEncoding
        );
        assert!(parse("sftp://h/a/../../..").unwrap().uri.path.is_root());
    }
}
