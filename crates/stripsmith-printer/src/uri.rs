//! Printer connection URIs: `tcp://host[:port]`, `file:///path`.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use crate::error::Error;

/// Raw print port of Brother network printers ("port 9100" raw TCP).
pub const DEFAULT_TCP_PORT: u16 = 9100;

/// Where a printer is reached.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrinterUri {
    /// Raw TCP print port. `host` holds an IPv6 address without brackets.
    Tcp { host: String, port: u16 },
    /// Byte dump: every job is appended to the file.
    File { path: PathBuf },
}

impl PrinterUri {
    /// Returns the network host, if the URI has one.
    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Tcp { host, .. } => Some(host),
            Self::File { .. } => None,
        }
    }
}

fn invalid(uri: &str, reason: &str) -> Error {
    Error::InvalidUri {
        uri: uri.to_owned(),
        reason: reason.to_owned(),
    }
}

impl FromStr for PrinterUri {
    type Err = Error;

    /// Parses `tcp://host[:port]` (IPv6 hosts in brackets) and
    /// `file:///absolute/path`. `usb://` is reserved for the USB transport.
    fn from_str(s: &str) -> Result<Self, Error> {
        let (scheme, rest) = s
            .split_once("://")
            .ok_or_else(|| invalid(s, "missing scheme, expected tcp:// or file://"))?;
        match scheme.to_ascii_lowercase().as_str() {
            "tcp" => parse_tcp(s, rest.strip_suffix('/').unwrap_or(rest)),
            "file" => {
                // RFC 8089: file:///path has an empty authority; only that
                // form is accepted, since a host part has no meaning here.
                if !rest.starts_with('/') || rest.len() < 2 {
                    return Err(invalid(s, "expected file:///absolute/path"));
                }
                Ok(Self::File {
                    path: PathBuf::from(rest),
                })
            }
            "usb" => Err(Error::UnsupportedScheme("usb".to_owned())),
            other => Err(Error::UnsupportedScheme(other.to_owned())),
        }
    }
}

fn parse_tcp(uri: &str, authority: &str) -> Result<PrinterUri, Error> {
    if authority.contains(['/', '?', '#', '@']) {
        return Err(invalid(uri, "expected tcp://host[:port] without path"));
    }
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (host, after) = inner
            .split_once(']')
            .ok_or_else(|| invalid(uri, "missing `]` after IPv6 address"))?;
        let port = match after {
            "" => None,
            p => Some(
                p.strip_prefix(':')
                    .ok_or_else(|| invalid(uri, "expected `:` after `]`"))?,
            ),
        };
        (host, port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) if !p.contains(':') => (h, Some(p)),
            Some(_) => return Err(invalid(uri, "IPv6 address needs brackets")),
            None => (authority, None),
        }
    };
    if host.is_empty() {
        return Err(invalid(uri, "missing host"));
    }
    let port = match port {
        None => DEFAULT_TCP_PORT,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n != 0 => n,
            _ => return Err(invalid(uri, "port must be 1-65535")),
        },
    };
    Ok(PrinterUri::Tcp {
        host: host.to_owned(),
        port,
    })
}

impl fmt::Display for PrinterUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp { host, port } if host.contains(':') => write!(f, "tcp://[{host}]:{port}"),
            Self::Tcp { host, port } => write!(f, "tcp://{host}:{port}"),
            Self::File { path } => write!(f, "file://{}", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(host: &str, port: u16) -> PrinterUri {
        PrinterUri::Tcp {
            host: host.into(),
            port,
        }
    }

    #[test]
    fn parses_and_displays() {
        let cases = [
            ("tcp://printer.local", tcp("printer.local", 9100)),
            ("tcp://10.0.0.5:9101", tcp("10.0.0.5", 9101)),
            ("TCP://10.0.0.5/", tcp("10.0.0.5", 9100)),
            ("tcp://[fe80::1]", tcp("fe80::1", 9100)),
            ("tcp://[::1]:9100", tcp("::1", 9100)),
        ];
        for (s, want) in cases {
            assert_eq!(s.parse::<PrinterUri>().unwrap(), want, "{s}");
        }
        assert_eq!(tcp("::1", 9100).to_string(), "tcp://[::1]:9100");
        assert_eq!(tcp("p", 9100).to_string(), "tcp://p:9100");
        let f: PrinterUri = "file:///tmp/out.bin".parse().unwrap();
        assert_eq!(
            f,
            PrinterUri::File {
                path: "/tmp/out.bin".into()
            }
        );
        assert_eq!(f.to_string(), "file:///tmp/out.bin");
        for uri in [tcp("::1", 1), tcp("h", 9100), f] {
            assert_eq!(uri.to_string().parse::<PrinterUri>().unwrap(), uri);
        }
    }

    #[test]
    fn rejects_invalid() {
        for s in [
            "printer.local",
            "tcp://",
            "tcp://:9100",
            "tcp://h:0",
            "tcp://h:70000",
            "tcp://h:x",
            "tcp://fe80::1",
            "tcp://[fe80::1",
            "tcp://h/path",
            "file://relative",
            "file://host/path",
        ] {
            let e = s.parse::<PrinterUri>().unwrap_err();
            assert!(e.to_string().starts_with("[uri error]: "), "{s}: {e}");
        }
        assert_eq!(
            "usb://04f9:2062"
                .parse::<PrinterUri>()
                .unwrap_err()
                .to_string(),
            "[uri error]: Unsupported printer URI scheme `usb`"
        );
    }
}
