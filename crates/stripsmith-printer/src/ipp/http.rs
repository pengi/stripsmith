//! HTTP/1.1 POST of one IPP message (RFC 8010 section 4), one connection
//! per exchange.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use super::MAX_BODY;
use crate::error::{Error, Result, Secs};
use crate::transport::connect_error;

const MAX_HEADER: usize = 16 * 1024;

/// Size of each write of document data; the write timeout is renewed per
/// piece from the remaining time.
const WRITE_CHUNK: usize = 64 * 1024;

/// Time to read an error reply after the server stopped taking the body.
const LATE_REPLY: Duration = Duration::from_secs(2);

fn http_err(what: impl fmt::Display) -> Error {
    Error::Ipp(format!("Invalid HTTP response: {what}"))
}

/// Returns `host` as it appears in a URI authority: IPv6 in brackets.
pub(crate) fn authority_host(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

/// Sends one HTTP POST with `ipp` followed by `document` as body and
/// returns the response body. The whole exchange, connect included, ends
/// at `timeout`.
pub(crate) fn post(
    host: &str,
    port: u16,
    path: &str,
    ipp: &[u8],
    document: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut s = connect_any(host, port, deadline, timeout)?;
    let header = format!(
        "POST {path} HTTP/1.1\r\nHost: {}:{port}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        authority_host(host),
        ipp.len() + document.len()
    );
    // Header and IPP message go out in one write; the document follows in
    // pieces straight from the caller's buffer.
    let mut head = header.into_bytes();
    head.extend_from_slice(ipp);
    let sent = send(&mut s, &head, deadline, timeout)
        .and_then(|()| send(&mut s, document, deadline, timeout));
    if let Err(e) = sent {
        // A server that rejects the request (HTTP 401, IPP error) may
        // answer and close before reading the whole body.
        let late = Instant::now() + LATE_REPLY.min(timeout);
        return receive(&mut s, late, timeout).map_err(|_| e);
    }
    receive(&mut s, deadline, timeout)
}

/// Connects to the first address of `host` that accepts before
/// `deadline`. `localhost` resolves to `::1` and `127.0.0.1`, and a CUPS
/// server may listen on only one of them.
fn connect_any(host: &str, port: u16, deadline: Instant, timeout: Duration) -> Result<TcpStream> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::Connect {
            host: host.to_owned(),
            source: e,
        })?
        .collect();
    let mut last = std::io::Error::new(ErrorKind::NotFound, "no address for host");
    for addr in addrs {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&addr, left) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(connect_error(host, timeout, last))
}

fn send(s: &mut TcpStream, mut bytes: &[u8], deadline: Instant, timeout: Duration) -> Result<()> {
    while !bytes.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Ipp(format!(
                "Cannot send IPP request within {} s",
                Secs(timeout)
            )));
        }
        s.set_write_timeout(Some(left))
            .map_err(|e| Error::io("Cannot set write timeout", e))?;
        let n = bytes.len().min(WRITE_CHUNK);
        match s.write(&bytes[..n]) {
            Ok(0) => {
                return Err(Error::io(
                    "Cannot send IPP request",
                    std::io::Error::from(ErrorKind::WriteZero),
                ));
            }
            Ok(w) => bytes = &bytes[w..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(Error::io("Cannot send IPP request", e)),
        }
    }
    Ok(())
}

fn receive(s: &mut TcpStream, deadline: Instant, timeout: Duration) -> Result<Vec<u8>> {
    let mut resp = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(body) = parse_http(&resp)? {
            return Ok(body);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Ipp(format!(
                "Missing complete IPP response within {} s",
                Secs(timeout)
            )));
        }
        s.set_read_timeout(Some(left))
            .map_err(|e| Error::io("Cannot set read timeout", e))?;
        match s.read(&mut chunk) {
            Ok(0) => return finish_at_eof(&resp),
            Ok(n) => {
                resp.extend_from_slice(&chunk[..n]);
                if resp.len() > MAX_HEADER + MAX_BODY + 1024 {
                    return Err(http_err(format!("larger than {MAX_BODY} bytes")));
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(Error::io("Cannot read IPP response", e)),
        }
    }
}

/// Framing of an HTTP response body.
enum Framing {
    Length(usize),
    Chunked,
    UntilClose,
}

/// Splits off and checks the header of the final response, skipping
/// interim 1xx responses (RFC 9110 section 15.2). Returns the framing and
/// the start of the body, `None` while incomplete.
fn parse_head(resp: &[u8]) -> Result<Option<(Framing, usize)>> {
    let mut offset = 0;
    loop {
        let rest = &resp[offset..];
        let Some(split) = rest.windows(4).position(|w| w == b"\r\n\r\n") else {
            if rest.len() > MAX_HEADER {
                return Err(http_err("header too long"));
            }
            return Ok(None);
        };
        if split > MAX_HEADER {
            return Err(http_err("header too long"));
        }
        let head = String::from_utf8_lossy(&rest[..split]);
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or_default();
        let mut parts = status.split_whitespace();
        let (Some(version), Some(code)) = (parts.next(), parts.next()) else {
            return Err(http_err(format!("status line `{status}`")));
        };
        if !version.starts_with("HTTP/1.") {
            return Err(http_err(format!("status line `{status}`")));
        }
        if code.len() == 3 && code.starts_with('1') {
            offset += split + 4;
            continue;
        }
        if code != "200" {
            return Err(Error::Ipp(format!("Unexpected HTTP status `{status}`")));
        }
        let mut framing = Framing::UntilClose;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
                framing = Framing::Chunked;
            } else if name == "content-length" && !matches!(framing, Framing::Chunked) {
                let n: usize = value
                    .parse()
                    .map_err(|_| http_err(format!("Content-Length `{value}`")))?;
                if n > MAX_BODY {
                    return Err(http_err(format!("body of {n} bytes, limit {MAX_BODY}")));
                }
                framing = Framing::Length(n);
            }
        }
        return Ok(Some((framing, offset + split + 4)));
    }
}

/// Returns the body once complete, `None` while more data is needed.
fn parse_http(resp: &[u8]) -> Result<Option<Vec<u8>>> {
    let Some((framing, start)) = parse_head(resp)? else {
        return Ok(None);
    };
    let data = &resp[start..];
    match framing {
        Framing::Length(n) if data.len() >= n => Ok(Some(data[..n].to_vec())),
        Framing::Length(_) | Framing::UntilClose => Ok(None),
        Framing::Chunked => dechunk(data),
    }
}

/// Completes a response when the server closed the connection.
fn finish_at_eof(resp: &[u8]) -> Result<Vec<u8>> {
    match parse_head(resp)? {
        None => Err(http_err("connection closed before end of header")),
        Some((Framing::UntilClose, start)) => Ok(resp[start..].to_vec()),
        Some(_) => Err(http_err("connection closed before end of body")),
    }
}

/// Decodes a chunked body (RFC 9112 section 7.1). Returns `None` while
/// incomplete.
fn dechunk(mut data: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = data.windows(2).position(|w| w == b"\r\n") else {
            if data.len() > 64 {
                return Err(http_err("chunk size line too long"));
            }
            return Ok(None);
        };
        let line = String::from_utf8_lossy(&data[..eol]);
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| http_err(format!("chunk size `{size_str}`")))?;
        if size > MAX_BODY || out.len() + size > MAX_BODY {
            return Err(http_err(format!("body larger than {MAX_BODY} bytes")));
        }
        data = &data[eol + 2..];
        if size == 0 {
            // Trailer fields are not used; the body is complete.
            return Ok(Some(out));
        }
        let Some(chunk) = data.get(..size) else {
            return Ok(None);
        };
        out.extend_from_slice(chunk);
        match data.get(size..size + 2) {
            None => return Ok(None),
            Some(b"\r\n") => data = &data[size + 2..],
            Some(_) => return Err(http_err("missing CRLF after chunk")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_framing() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcEXTRA";
        assert_eq!(parse_http(ok).unwrap().unwrap(), b"abc");
        assert!(
            parse_http(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc")
                .unwrap()
                .is_none()
        );
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n";
        assert_eq!(parse_http(chunked).unwrap().unwrap(), b"abcde");
        assert!(parse_http(&chunked[..60]).unwrap().is_none());
        assert!(
            parse_http(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n").is_err()
        );
        assert!(
            parse_http(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFF\r\n")
                .is_err()
        );
        let e = parse_http(b"HTTP/1.1 404 Not Found\r\n\r\n").unwrap_err();
        assert_eq!(
            e.to_string(),
            "[ipp error]: Unexpected HTTP status `HTTP/1.1 404 Not Found`"
        );
        assert!(parse_http(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n").is_err());
        assert!(parse_http(b"garbage\r\n\r\n").is_err());
        assert_eq!(
            finish_at_eof(b"HTTP/1.0 200 OK\r\n\r\nxyz").unwrap(),
            b"xyz"
        );
        assert!(finish_at_eof(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc").is_err());
        assert!(parse_http(&vec![b'a'; MAX_HEADER + 1]).is_err());
    }

    #[test]
    fn skips_interim_responses() {
        let r = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        assert_eq!(parse_http(r).unwrap().unwrap(), b"ok");
        assert!(
            parse_http(b"HTTP/1.1 100 Continue\r\n\r\n")
                .unwrap()
                .is_none()
        );
    }
}
