//! Minimal IPP Get-Printer-Attributes client: RFC 8010 encoding, RFC 8011
//! semantics, over plain HTTP/1.1 (RFC 8010 section 4).
//!
//! Replies are untrusted: every read is bounds-checked, the response size,
//! attribute count and collection depth are limited, and the whole exchange
//! has a deadline.

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use super::{PrinterState, ProbeResult, ProbeSource, width_from_media_name};
use crate::error::{Error, Result};
use crate::transport::connect_tcp;

pub const IPP_PORT: u16 = 631;

/// Printer resource of Brother network printers; `/ipp` answers the same.
pub const DEFAULT_PATH: &str = "/ipp/print";

/// Largest accepted IPP body. The PT-P750W sends 5280 bytes for all
/// attributes.
pub const MAX_BODY: usize = 256 * 1024;
const MAX_HEADER: usize = 16 * 1024;
const MAX_ATTRIBUTES: usize = 4096;
const MAX_DEPTH: usize = 8;

/// Get-Printer-Attributes operation id (RFC 8011 section 5.4.15).
const OP_GET_PRINTER_ATTRIBUTES: u16 = 0x000B;

// Delimiter tags (RFC 8010 section 3.5.1).
const TAG_OPERATION: u8 = 0x01;
const TAG_END: u8 = 0x03;

// Value tags (RFC 8010 section 3.5.2).
const TAG_INTEGER: u8 = 0x21;
const TAG_BOOLEAN: u8 = 0x22;
const TAG_ENUM: u8 = 0x23;
const TAG_DATETIME: u8 = 0x31;
const TAG_RESOLUTION: u8 = 0x32;
const TAG_RANGE: u8 = 0x33;
const TAG_BEG_COLLECTION: u8 = 0x34;
const TAG_TEXT_WITH_LANG: u8 = 0x35;
const TAG_NAME_WITH_LANG: u8 = 0x36;
const TAG_END_COLLECTION: u8 = 0x37;
const TAG_KEYWORD: u8 = 0x44;
const TAG_URI: u8 = 0x45;
const TAG_CHARSET: u8 = 0x47;
const TAG_NATURAL_LANGUAGE: u8 = 0x48;
const TAG_MEMBER_NAME: u8 = 0x4A;

/// Attributes the status probe asks for. Asking for these instead of `all`
/// keeps the printer's name and network identifiers out of the reply.
pub const STATUS_ATTRIBUTES: [&str; 6] = [
    "printer-state",
    "printer-state-reasons",
    "printer-state-message",
    "media-ready",
    "media-col-ready",
    "printer-make-and-model",
];

fn err(what: impl fmt::Display) -> Error {
    Error::Probe(format!("Invalid IPP response: {what}"))
}

fn push_attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
}

/// Encodes a Get-Printer-Attributes request (RFC 8011 section 4.2.5.1).
pub fn encode_request(printer_uri: &str, requested: &[&str]) -> Vec<u8> {
    let mut out = vec![0x01, 0x01];
    out.extend_from_slice(&OP_GET_PRINTER_ATTRIBUTES.to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes());
    out.push(TAG_OPERATION);
    push_attr(&mut out, TAG_CHARSET, "attributes-charset", b"utf-8");
    push_attr(
        &mut out,
        TAG_NATURAL_LANGUAGE,
        "attributes-natural-language",
        b"en",
    );
    push_attr(&mut out, TAG_URI, "printer-uri", printer_uri.as_bytes());
    for (i, kw) in requested.iter().enumerate() {
        // Additional values of a multi-valued attribute have an empty name.
        let name = if i == 0 { "requested-attributes" } else { "" };
        push_attr(&mut out, TAG_KEYWORD, name, kw.as_bytes());
    }
    out.push(TAG_END);
    out
}

/// One decoded attribute value.
#[derive(Debug, Clone, PartialEq)]
pub enum IppValue {
    Integer(i32),
    Boolean(bool),
    Enum(i32),
    Range(i32, i32),
    Resolution {
        x: i32,
        y: i32,
        unit: u8,
    },
    /// Text, name, keyword, URI, charset and other string types.
    Text(String),
    Collection(Vec<Member>),
    /// Out-of-band value (RFC 8010 section 3.5.2: unsupported, unknown,
    /// no-value, ...).
    OutOfBand(u8),
    Other {
        tag: u8,
        bytes: Vec<u8>,
    },
}

/// Member of a collection value.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub name: String,
    pub values: Vec<IppValue>,
}

impl IppValue {
    /// Returns the integer of an integer or enum value.
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Self::Integer(v) | Self::Enum(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }

    /// Returns the first value of collection member `name`.
    pub fn member(&self, name: &str) -> Option<&IppValue> {
        match self {
            Self::Collection(members) => members
                .iter()
                .find(|m| m.name == name)
                .and_then(|m| m.values.first()),
            _ => None,
        }
    }
}

impl fmt::Display for IppValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(v) | Self::Enum(v) => write!(f, "{v}"),
            Self::Boolean(b) => write!(f, "{b}"),
            Self::Range(a, b) => write!(f, "{a}-{b}"),
            Self::Resolution { x, y, unit } => {
                let unit = match unit {
                    3 => "dpi",
                    4 => "dpcm",
                    _ => "?",
                };
                write!(f, "{x}x{y}{unit}")
            }
            Self::Text(s) => f.write_str(s),
            Self::Collection(members) => {
                f.write_str("{")?;
                for (i, m) in members.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{}=", m.name)?;
                    for (j, v) in m.values.iter().enumerate() {
                        if j > 0 {
                            f.write_str(",")?;
                        }
                        write!(f, "{v}")?;
                    }
                }
                f.write_str("}")
            }
            Self::OutOfBand(0x10) => f.write_str("unsupported"),
            Self::OutOfBand(0x12) => f.write_str("unknown"),
            Self::OutOfBand(0x13) => f.write_str("no-value"),
            Self::OutOfBand(t) => write!(f, "out-of-band {t:02X}h"),
            Self::Other { tag, bytes } => {
                write!(f, "tag {tag:02X}h [")?;
                for (i, b) in bytes.iter().enumerate() {
                    if i > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{b:02X}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// One attribute with its values.
#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    /// Delimiter tag of the group (4: printer attributes).
    pub group: u8,
    pub name: String,
    pub values: Vec<IppValue>,
}

/// Decoded IPP response.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub version: (u8, u8),
    pub status_code: u16,
    pub request_id: u32,
    pub attributes: Vec<Attribute>,
}

impl Response {
    /// Returns the first attribute called `name`.
    pub fn get(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name == name)
    }

    /// Returns the first value of attribute `name`.
    pub fn first(&self, name: &str) -> Option<&IppValue> {
        self.get(name).and_then(|a| a.values.first())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self
            .pos
            .checked_add(n)
            .and_then(|end| self.buf.get(self.pos..end))
            .ok_or_else(|| err("truncated"))?;
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    /// Reads name and value of one attribute after its tag (RFC 8010
    /// section 3.1.4).
    fn name_value(&mut self) -> Result<(String, &'a [u8])> {
        let nl = usize::from(self.u16()?);
        let name = String::from_utf8_lossy(self.take(nl)?).into_owned();
        let vl = usize::from(self.u16()?);
        Ok((name, self.take(vl)?))
    }
}

fn be_i32(b: &[u8]) -> i32 {
    i32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn decode_value(tag: u8, v: &[u8]) -> IppValue {
    match tag {
        TAG_INTEGER if v.len() == 4 => IppValue::Integer(be_i32(v)),
        TAG_ENUM if v.len() == 4 => IppValue::Enum(be_i32(v)),
        TAG_BOOLEAN if v.len() == 1 => IppValue::Boolean(v[0] != 0),
        TAG_RANGE if v.len() == 8 => IppValue::Range(be_i32(&v[..4]), be_i32(&v[4..])),
        TAG_RESOLUTION if v.len() == 9 => IppValue::Resolution {
            x: be_i32(&v[..4]),
            y: be_i32(&v[4..8]),
            unit: v[8],
        },
        TAG_TEXT_WITH_LANG | TAG_NAME_WITH_LANG => {
            // RFC 8010 section 3.9: language length, language, text
            // length, text.
            let mut r = Reader { buf: v, pos: 0 };
            let text = r
                .u16()
                .and_then(|n| r.take(usize::from(n)))
                .and_then(|_| r.u16())
                .and_then(|n| r.take(usize::from(n)));
            match text {
                Ok(t) => IppValue::Text(String::from_utf8_lossy(t).into_owned()),
                Err(_) => IppValue::Other {
                    tag,
                    bytes: v.to_vec(),
                },
            }
        }
        0x10..=0x1F => IppValue::OutOfBand(tag),
        TAG_DATETIME => IppValue::Other {
            tag,
            bytes: v.to_vec(),
        },
        0x40..=0x5F => IppValue::Text(String::from_utf8_lossy(v).into_owned()),
        _ => IppValue::Other {
            tag,
            bytes: v.to_vec(),
        },
    }
}

/// Reads a collection after its begCollection value (RFC 8010 section
/// 3.1.6).
fn read_collection(r: &mut Reader<'_>, depth: usize) -> Result<IppValue> {
    if depth > MAX_DEPTH {
        return Err(err("collections nested too deep"));
    }
    let mut members: Vec<Member> = Vec::new();
    loop {
        let tag = r.u8()?;
        let (_, value) = r.name_value()?;
        match tag {
            TAG_END_COLLECTION => break,
            TAG_MEMBER_NAME => {
                if members.len() >= MAX_ATTRIBUTES {
                    return Err(err("too many collection members"));
                }
                members.push(Member {
                    name: String::from_utf8_lossy(value).into_owned(),
                    values: Vec::new(),
                });
            }
            _ => {
                let v = if tag == TAG_BEG_COLLECTION {
                    read_collection(r, depth + 1)?
                } else {
                    decode_value(tag, value)
                };
                let last = members
                    .last_mut()
                    .ok_or_else(|| err("member value without name"))?;
                if last.values.len() >= MAX_ATTRIBUTES {
                    return Err(err("too many values"));
                }
                last.values.push(v);
            }
        }
    }
    Ok(IppValue::Collection(members))
}

/// Decodes an IPP response body.
pub fn decode_response(buf: &[u8]) -> Result<Response> {
    if buf.len() > MAX_BODY {
        return Err(err(format!("{} bytes, limit {MAX_BODY}", buf.len())));
    }
    let mut r = Reader { buf, pos: 0 };
    let version = (r.u8()?, r.u8()?);
    let status_code = r.u16()?;
    let id = r.take(4)?;
    let request_id = u32::from_be_bytes([id[0], id[1], id[2], id[3]]);
    let mut attributes: Vec<Attribute> = Vec::new();
    let mut group = 0u8;
    let mut values = 0usize;
    loop {
        let tag = r.u8()?;
        if tag == TAG_END {
            break;
        }
        if tag < 0x10 {
            group = tag;
            continue;
        }
        if group == 0 {
            return Err(err("attribute before first group"));
        }
        values += 1;
        if values > MAX_ATTRIBUTES {
            return Err(err("too many attributes"));
        }
        let (name, value) = r.name_value()?;
        let v = if tag == TAG_BEG_COLLECTION {
            read_collection(&mut r, 1)?
        } else if tag == TAG_END_COLLECTION || tag == TAG_MEMBER_NAME {
            return Err(err(format!("tag {tag:02X}h outside collection")));
        } else {
            decode_value(tag, value)
        };
        if name.is_empty() {
            let last = attributes
                .last_mut()
                .ok_or_else(|| err("additional value without attribute"))?;
            last.values.push(v);
        } else {
            attributes.push(Attribute {
                group,
                name,
                values: vec![v],
            });
        }
    }
    Ok(Response {
        version,
        status_code,
        request_id,
        attributes,
    })
}

/// Turns a Get-Printer-Attributes response into a probe result.
pub fn status_from_response(resp: &Response) -> Result<ProbeResult> {
    // RFC 8011 section 4.1.6: 0x0000-0x00FF are successful status codes.
    if resp.status_code > 0x00FF {
        return Err(Error::Probe(format!(
            "Unexpected IPP status-code {:#06x}",
            resp.status_code
        )));
    }
    // RFC 8011 section 5.4.11: 3 idle, 4 processing, 5 stopped.
    let state = match resp.first("printer-state").and_then(IppValue::as_int) {
        Some(3) => PrinterState::Idle,
        Some(4) => PrinterState::Processing,
        Some(5) => PrinterState::Stopped,
        _ => PrinterState::Unknown,
    };
    let reasons = resp
        .get("printer-state-reasons")
        .map(|a| {
            a.values
                .iter()
                .filter_map(IppValue::as_text)
                .filter(|s| *s != "none")
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let media_name = resp
        .first("media-ready")
        .and_then(IppValue::as_text)
        .map(str::to_owned);
    // media-col-ready x-dimension is in hundredths of a millimetre (PWG
    // 5100.3); the printer reports 900 for 9 mm tape.
    let col_width = resp
        .first("media-col-ready")
        .and_then(|c| c.member("media-size"))
        .and_then(|s| s.member("x-dimension"))
        .and_then(IppValue::as_int)
        .filter(|&x| x > 0 && x < 100_000)
        .map(|x| f64::from(x) / 100.0);
    let loaded_width_mm =
        col_width.or_else(|| media_name.as_deref().and_then(width_from_media_name));
    let make_and_model = resp
        .first("printer-make-and-model")
        .and_then(IppValue::as_text)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(ProbeResult {
        state,
        reasons,
        loaded_width_mm,
        media_name,
        source: ProbeSource::Ipp,
        cassette: None,
        loaded_tape: None,
        make_and_model,
    }
    .without_width_if_blocked())
}

/// IPP client for one printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IppClient {
    pub host: String,
    pub port: u16,
    pub path: String,
    /// Deadline of one request: connect, send and receive.
    pub timeout: Duration,
}

impl IppClient {
    /// Returns a client for `host` on port 631, path `/ipp/print`, 5 s.
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            port: IPP_PORT,
            path: DEFAULT_PATH.to_owned(),
            timeout: super::PROBE_TIMEOUT,
        }
    }

    /// Returns the `ipp://` URI of the printer resource.
    pub fn printer_uri(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("ipp://{host}:{}{}", self.port, self.path)
    }

    /// Sends Get-Printer-Attributes and returns the raw IPP body.
    pub fn fetch_raw(&self, requested: &[&str]) -> Result<Vec<u8>> {
        let body = encode_request(&self.printer_uri(), requested);
        post(self, &body)
    }

    /// Sends Get-Printer-Attributes and decodes the reply.
    pub fn get_printer_attributes(&self, requested: &[&str]) -> Result<Response> {
        decode_response(&self.fetch_raw(requested)?)
    }

    /// Reads state, reasons and loaded media.
    pub fn probe(&self) -> Result<ProbeResult> {
        status_from_response(&self.get_printer_attributes(&STATUS_ATTRIBUTES)?)
    }
}

fn http_err(what: impl fmt::Display) -> Error {
    Error::Probe(format!("Invalid HTTP response: {what}"))
}

/// Sends one HTTP POST with an IPP body and returns the response body.
fn post(c: &IppClient, body: &[u8]) -> Result<Vec<u8>> {
    let deadline = Instant::now() + c.timeout;
    let mut s = connect_tcp(&c.host, c.port, c.timeout)?;
    let host = if c.host.contains(':') {
        format!("[{}]", c.host)
    } else {
        c.host.clone()
    };
    let header = format!(
        "POST {} HTTP/1.1\r\nHost: {host}:{}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        c.path,
        c.port,
        body.len()
    );
    let mut request = header.into_bytes();
    request.extend_from_slice(body);
    s.set_write_timeout(Some(c.timeout))
        .map_err(|e| Error::io("Cannot set write timeout", e))?;
    s.write_all(&request)
        .map_err(|e| Error::io("Cannot send IPP request", e))?;

    let mut resp = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(body) = parse_http(&resp)? {
            return Ok(body);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Probe(format!(
                "Missing complete IPP response within {} s",
                c.timeout.as_secs_f64()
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

/// Splits off and checks the header. Returns `None` while incomplete.
fn parse_head(resp: &[u8]) -> Result<Option<(Framing, usize)>> {
    let Some(split) = resp.windows(4).position(|w| w == b"\r\n\r\n") else {
        if resp.len() > MAX_HEADER {
            return Err(http_err("header too long"));
        }
        return Ok(None);
    };
    if split > MAX_HEADER {
        return Err(http_err("header too long"));
    }
    let head = String::from_utf8_lossy(&resp[..split]);
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let mut parts = status.split_whitespace();
    let (Some(version), Some(code)) = (parts.next(), parts.next()) else {
        return Err(http_err(format!("status line `{status}`")));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(http_err(format!("status line `{status}`")));
    }
    if code != "200" {
        return Err(Error::Probe(format!("Unexpected HTTP status `{status}`")));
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
    Ok(Some((framing, split + 4)))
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

    /// Builds a response with the given attribute bytes after the header.
    fn response(attrs: &[u8]) -> Vec<u8> {
        let mut out = vec![1, 1, 0, 0, 0, 0, 0, 1, 0x01];
        push_attr(&mut out, TAG_CHARSET, "attributes-charset", b"utf-8");
        out.push(0x04);
        out.extend_from_slice(attrs);
        out.push(TAG_END);
        out
    }

    fn sample_attrs() -> Vec<u8> {
        let mut a = Vec::new();
        push_attr(&mut a, TAG_ENUM, "printer-state", &5i32.to_be_bytes());
        push_attr(&mut a, TAG_KEYWORD, "printer-state-reasons", b"cover-open");
        push_attr(&mut a, TAG_KEYWORD, "", b"media-low-warning");
        push_attr(&mut a, TAG_KEYWORD, "media-ready", b"roll_current_12x0mm");
        push_attr(&mut a, TAG_BEG_COLLECTION, "media-col-ready", b"");
        push_attr(&mut a, TAG_MEMBER_NAME, "", b"media-size");
        push_attr(&mut a, TAG_BEG_COLLECTION, "", b"");
        push_attr(&mut a, TAG_MEMBER_NAME, "", b"x-dimension");
        push_attr(&mut a, TAG_INTEGER, "", &1200i32.to_be_bytes());
        push_attr(&mut a, TAG_END_COLLECTION, "", b"");
        push_attr(&mut a, TAG_END_COLLECTION, "", b"");
        a
    }

    #[test]
    fn decodes_status() {
        let resp = decode_response(&response(&sample_attrs())).unwrap();
        let st = status_from_response(&resp).unwrap();
        assert_eq!(st.state, PrinterState::Stopped);
        assert_eq!(st.reasons, ["cover-open", "media-low-warning"]);
        // Stopped: the width is not trusted.
        assert_eq!(st.loaded_width_mm, None);
        assert_eq!(st.media_name.as_deref(), Some("roll_current_12x0mm"));
        assert_eq!(st.make_and_model, None);
        assert_eq!(
            resp.first("media-col-ready").unwrap().to_string(),
            "{media-size={x-dimension=1200}}"
        );
    }

    #[test]
    fn reads_make_and_model() {
        let mut a = Vec::new();
        push_attr(&mut a, TAG_ENUM, "printer-state", &3i32.to_be_bytes());
        push_attr(&mut a, 0x41, "printer-make-and-model", b"Brother PT-P750W");
        let resp = decode_response(&response(&a)).unwrap();
        let st = status_from_response(&resp).unwrap();
        assert_eq!(st.make_and_model.as_deref(), Some("Brother PT-P750W"));
    }

    #[test]
    fn cover_open_hides_bogus_width() {
        let mut a = Vec::new();
        push_attr(&mut a, TAG_ENUM, "printer-state", &5i32.to_be_bytes());
        push_attr(&mut a, TAG_KEYWORD, "printer-state-reasons", b"cover-open");
        push_attr(&mut a, TAG_KEYWORD, "media-ready", b"roll_current_24x0mm");
        let resp = decode_response(&response(&a)).unwrap();
        let st = status_from_response(&resp).unwrap();
        assert_eq!(st.loaded_width_mm, None);
        assert_eq!(st.media_name.as_deref(), Some("roll_current_24x0mm"));

        // Blocking reason with the state still idle.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_ENUM, "printer-state", &3i32.to_be_bytes());
        push_attr(&mut a, TAG_KEYWORD, "printer-state-reasons", b"cover-open");
        push_attr(&mut a, TAG_KEYWORD, "media-ready", b"roll_current_24x0mm");
        let resp = decode_response(&response(&a)).unwrap();
        assert_eq!(status_from_response(&resp).unwrap().loaded_width_mm, None);

        // Ready printer keeps its width.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_ENUM, "printer-state", &3i32.to_be_bytes());
        push_attr(&mut a, TAG_KEYWORD, "media-ready", b"roll_current_9x0mm");
        let resp = decode_response(&response(&a)).unwrap();
        assert_eq!(
            status_from_response(&resp).unwrap().loaded_width_mm,
            Some(9.0)
        );
    }

    #[test]
    fn every_truncation_fails_cleanly() {
        let full = response(&sample_attrs());
        for n in 0..full.len() {
            assert!(decode_response(&full[..n]).is_err(), "prefix {n}");
        }
    }

    #[test]
    fn rejects_malformed() {
        // Member value without member name.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_BEG_COLLECTION, "c", b"");
        push_attr(&mut a, TAG_INTEGER, "", &1i32.to_be_bytes());
        assert!(decode_response(&response(&a)).is_err());
        // Additional value first.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_KEYWORD, "", b"x");
        let mut r = vec![1, 1, 0, 0, 0, 0, 0, 1, 0x04];
        r.extend_from_slice(&a);
        r.push(TAG_END);
        assert!(decode_response(&r).is_err());
        // Deep nesting.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_BEG_COLLECTION, "c", b"");
        for _ in 0..20 {
            push_attr(&mut a, TAG_MEMBER_NAME, "", b"m");
            push_attr(&mut a, TAG_BEG_COLLECTION, "", b"");
        }
        let e = decode_response(&response(&a)).unwrap_err();
        assert!(e.to_string().contains("nested too deep"), "{e}");
        // Stray end of collection.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_END_COLLECTION, "x", b"");
        assert!(decode_response(&response(&a)).is_err());
        // Wrong value sizes decode as opaque values, not panics.
        let mut a = Vec::new();
        push_attr(&mut a, TAG_ENUM, "printer-state", &[1, 2]);
        push_attr(&mut a, TAG_TEXT_WITH_LANG, "msg", &[0, 9, b'x']);
        let resp = decode_response(&response(&a)).unwrap();
        assert_eq!(
            status_from_response(&resp).unwrap().state,
            PrinterState::Unknown
        );
    }

    #[test]
    fn error_status_code() {
        let mut r = response(&[]);
        r[2] = 0x04;
        let resp = decode_response(&r).unwrap();
        assert_eq!(
            status_from_response(&resp).unwrap_err().to_string(),
            "[probe error]: Unexpected IPP status-code 0x0400"
        );
    }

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
            "[probe error]: Unexpected HTTP status `HTTP/1.1 404 Not Found`"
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
}
