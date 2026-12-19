//! Printer connection URIs: `tcp://host[:port]`, `ipp://host[:port]/path`,
//! `file:///path`.
//!
//! On Windows a `file://` URI names a drive path as `file:///C:/dir/out.bin`
//! (RFC 8089, appendix E.2) and a UNC path as `file:////server/share/out.bin`.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use crate::error::Error;

/// Raw print port of Brother network printers ("port 9100" raw TCP).
pub const DEFAULT_TCP_PORT: u16 = 9100;

/// Default IPP port (RFC 8010 section 8.1).
pub const DEFAULT_IPP_PORT: u16 = 631;

/// Resource of an `ipp://host` URI without path: the IPP Everywhere
/// printer resource (PWG 5100.14 section 4.1).
pub const DEFAULT_IPP_PATH: &str = "/ipp/print";

/// Where a printer is reached.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrinterUri {
    /// Raw TCP print port. `host` holds an IPv6 address without brackets.
    Tcp { host: String, port: u16 },
    /// Page printer over IPP: a CUPS queue
    /// (`ipp://localhost:631/printers/<queue>`) or a driverless printer.
    /// `host` holds an IPv6 address without brackets; `path` starts with
    /// `/`.
    Ipp {
        host: String,
        port: u16,
        path: String,
    },
    /// Byte dump: every job is appended to the file.
    File { path: PathBuf },
}

impl PrinterUri {
    /// Returns the network host, if the URI has one.
    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Tcp { host, .. } | Self::Ipp { host, .. } => Some(host),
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

    /// Parses `tcp://host[:port]`, `ipp://host[:port][/path]` (IPv6 hosts
    /// in brackets) and `file:///absolute/path` (`file:///C:/path` on
    /// Windows). `usb://` is reserved for the USB transport; `ipps://` (IPP
    /// over TLS) is refused.
    fn from_str(s: &str) -> Result<Self, Error> {
        let (scheme, rest) = s
            .split_once("://")
            .ok_or_else(|| invalid(s, "missing scheme, expected tcp://, ipp:// or file://"))?;
        match scheme.to_ascii_lowercase().as_str() {
            "tcp" => parse_tcp(s, rest.strip_suffix('/').unwrap_or(rest)),
            "ipp" => parse_ipp(s, rest),
            "ipps" => Err(invalid(
                s,
                "IPP over TLS (ipps://) unsupported, expected ipp://",
            )),
            "file" => {
                // RFC 8089: file:///path has an empty authority; only that
                // form is accepted, since a host part has no meaning here.
                if !rest.starts_with('/') || rest.len() < 2 {
                    return Err(invalid(s, "expected file:///absolute/path"));
                }
                Ok(Self::File {
                    path: file_path(rest),
                })
            }
            "usb" => Err(Error::UnsupportedScheme("usb".to_owned())),
            other => Err(Error::UnsupportedScheme(other.to_owned())),
        }
    }
}

/// Returns the path of a `file://` URI from the part after `file://`, which
/// starts with `/`.
#[cfg(not(windows))]
fn file_path(rest: &str) -> PathBuf {
    PathBuf::from(rest)
}

/// Returns the path of a `file://` URI from the part after `file://`, which
/// starts with `/`: `/C:/dir` becomes `C:\dir`, `//server/share` becomes
/// `\\server\share`, and `/dir` stays rooted on the current drive.
#[cfg(windows)]
fn file_path(rest: &str) -> PathBuf {
    let rest = match rest.strip_prefix('/') {
        Some(p) if has_drive(p) => p,
        _ => rest,
    };
    PathBuf::from(rest.replace('/', "\\"))
}

/// Tells whether `s` starts with a drive letter and colon, followed by a
/// separator or nothing.
#[cfg(windows)]
fn has_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b.get(2), None | Some(b'/' | b'\\'))
}

/// Writes `path` as the part of a `file://` URI after `file://`.
#[cfg(not(windows))]
fn fmt_file_path(f: &mut fmt::Formatter<'_>, path: &std::path::Path) -> fmt::Result {
    write!(f, "{}", path.display())
}

/// Writes `path` as the part of a `file://` URI after `file://`, with `/`
/// separators and a `/` before the drive letter. The verbatim prefix `\\?\`
/// of a canonicalized drive path is dropped.
#[cfg(windows)]
fn fmt_file_path(f: &mut fmt::Formatter<'_>, path: &std::path::Path) -> fmt::Result {
    let s = path.to_string_lossy();
    let s = match s.strip_prefix(r"\\?\") {
        Some(p) if has_drive(p) => p,
        _ => &s,
    };
    let s = s.replace('\\', "/");
    if has_drive(&s) {
        write!(f, "/{s}")
    } else {
        write!(f, "{s}")
    }
}

fn parse_tcp(uri: &str, authority: &str) -> Result<PrinterUri, Error> {
    if authority.contains(['/', '?', '#', '@']) {
        return Err(invalid(uri, "expected tcp://host[:port] without path"));
    }
    let (host, port) = parse_authority(uri, authority, DEFAULT_TCP_PORT)?;
    Ok(PrinterUri::Tcp { host, port })
}

/// Parses the part after `ipp://`: authority, then an optional absolute
/// path (RFC 3510 section 4).
fn parse_ipp(uri: &str, rest: &str) -> Result<PrinterUri, Error> {
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if rest.contains(['?', '#']) {
        return Err(invalid(
            uri,
            "expected ipp://host[:port]/path without query",
        ));
    }
    if authority.contains('@') {
        return Err(invalid(uri, "expected ipp://host[:port]/path without user"));
    }
    if path.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid(uri, "invalid character in path"));
    }
    let (host, port) = parse_authority(uri, authority, DEFAULT_IPP_PORT)?;
    let path = match path {
        "" | "/" => DEFAULT_IPP_PATH.to_owned(),
        p => p.to_owned(),
    };
    Ok(PrinterUri::Ipp { host, port, path })
}

/// Parses `host[:port]`, an IPv6 host in brackets.
fn parse_authority(uri: &str, authority: &str, default_port: u16) -> Result<(String, u16), Error> {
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
        None => default_port,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n != 0 => n,
            _ => return Err(invalid(uri, "port must be 1-65535")),
        },
    };
    Ok((host.to_owned(), port))
}

impl fmt::Display for PrinterUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp { host, port } if host.contains(':') => write!(f, "tcp://[{host}]:{port}"),
            Self::Tcp { host, port } => write!(f, "tcp://{host}:{port}"),
            Self::Ipp { host, port, path } if host.contains(':') => {
                write!(f, "ipp://[{host}]:{port}{path}")
            }
            Self::Ipp { host, port, path } => write!(f, "ipp://{host}:{port}{path}"),
            Self::File { path } => {
                f.write_str("file://")?;
                fmt_file_path(f, path)
            }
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

    fn ipp(host: &str, port: u16, path: &str) -> PrinterUri {
        PrinterUri::Ipp {
            host: host.into(),
            port,
            path: path.into(),
        }
    }

    #[test]
    fn parses_and_displays_ipp() {
        let cases = [
            (
                "ipp://localhost:631/printers/Office",
                ipp("localhost", 631, "/printers/Office"),
            ),
            (
                "ipp://printer.local",
                ipp("printer.local", 631, "/ipp/print"),
            ),
            ("IPP://10.0.0.7/", ipp("10.0.0.7", 631, "/ipp/print")),
            (
                "ipp://10.0.0.7:8631/ipp/print",
                ipp("10.0.0.7", 8631, "/ipp/print"),
            ),
            ("ipp://[fe80::1]/ipp", ipp("fe80::1", 631, "/ipp")),
            (
                "ipp://[::1]:631/printers/a%20b",
                ipp("::1", 631, "/printers/a%20b"),
            ),
        ];
        for (s, want) in cases {
            let got = s.parse::<PrinterUri>().unwrap();
            assert_eq!(got, want, "{s}");
            assert_eq!(got.to_string().parse::<PrinterUri>().unwrap(), want, "{s}");
        }
        assert_eq!(
            ipp("::1", 631, "/ipp/print").to_string(),
            "ipp://[::1]:631/ipp/print"
        );
        assert_eq!(
            ipp("localhost", 631, "/printers/q").to_string(),
            "ipp://localhost:631/printers/q"
        );
        assert_eq!(ipp("h", 1, "/x").host(), Some("h"));
    }

    #[test]
    fn rejects_invalid_ipp() {
        for s in [
            "ipp://",
            "ipp:///printers/q",
            "ipp://h:0/ipp",
            "ipp://fe80::1/ipp",
            "ipp://user@h/ipp",
            "ipp://h/ipp?x=1",
            "ipp://h/ipp#f",
            "ipp://h/a b",
        ] {
            let e = s.parse::<PrinterUri>().unwrap_err();
            assert!(e.to_string().starts_with("[uri error]: "), "{s}: {e}");
        }
        assert_eq!(
            "ipps://printer.local/ipp/print"
                .parse::<PrinterUri>()
                .unwrap_err()
                .to_string(),
            "[uri error]: Invalid printer URI `ipps://printer.local/ipp/print`: IPP over TLS (ipps://) unsupported, expected ipp://"
        );
    }

    #[test]
    fn file_uri_of_temp_path_round_trips() {
        let path = std::env::temp_dir().join("dir with space").join("out.bin");
        let uri = PrinterUri::File { path: path.clone() };
        let s = uri.to_string();
        assert!(s.starts_with("file:///"), "{s}");
        assert!(!s.contains('\\'), "{s}");
        assert_eq!(s.parse::<PrinterUri>().unwrap(), PrinterUri::File { path });
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_file_paths_stay_verbatim() {
        let f: PrinterUri = "file:///C:/dir/out.bin".parse().unwrap();
        assert_eq!(
            f,
            PrinterUri::File {
                path: "/C:/dir/out.bin".into()
            }
        );
        assert_eq!(f.to_string(), "file:///C:/dir/out.bin");
    }

    #[cfg(windows)]
    #[test]
    fn windows_file_paths() {
        let cases = [
            ("file:///C:/dir/out.bin", r"C:\dir\out.bin"),
            ("file:///d:/out.bin", r"d:\out.bin"),
            ("file:////server/share/out.bin", r"\\server\share\out.bin"),
            ("file:///dir/out.bin", r"\dir\out.bin"),
        ];
        for (s, path) in cases {
            let uri: PrinterUri = s.parse().unwrap();
            let want = PrinterUri::File { path: path.into() };
            assert_eq!(uri, want, "{s}");
            if let PrinterUri::File { path: p } = &uri {
                assert_eq!(p.as_os_str(), path, "{s}");
            }
            assert_eq!(want.to_string(), s);
        }
        let backslash = PrinterUri::File {
            path: r"C:\dir\out.bin".into(),
        };
        assert_eq!(backslash.to_string(), "file:///C:/dir/out.bin");
        let verbatim = PrinterUri::File {
            path: r"\\?\C:\dir\out.bin".into(),
        };
        assert_eq!(verbatim.to_string(), "file:///C:/dir/out.bin");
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
