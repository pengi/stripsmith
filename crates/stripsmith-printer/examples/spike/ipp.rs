//! Minimal IPP Get-Printer-Attributes client (RFC 8010 encoding, RFC 8011
//! semantics) over plain HTTP/1.1.

use std::io::{Read, Write};
use std::time::Duration;

use crate::{SpikeError, hex};

pub const IPP_PORT: u16 = 631;

/// Get-Printer-Attributes operation id (RFC 8011 section 5.4.15 table).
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

/// One attribute with its values rendered as text.
pub struct Attribute {
    pub group: u8,
    pub name: String,
    pub values: Vec<String>,
}

pub struct Response {
    pub version: (u8, u8),
    pub status_code: u16,
    pub attributes: Vec<Attribute>,
}

fn ipp_err(what: &str) -> SpikeError {
    SpikeError::Protocol(format!("[ipp error]: Invalid IPP response: {what}"))
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], SpikeError> {
        let s = self
            .buf
            .get(self.pos..self.pos + n)
            .ok_or_else(|| ipp_err("truncated"))?;
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, SpikeError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, SpikeError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    /// Reads name and value of one attribute-with-one-value after its tag.
    fn name_value(&mut self) -> Result<(String, &'a [u8]), SpikeError> {
        let nl = usize::from(self.u16()?);
        let name = String::from_utf8_lossy(self.take(nl)?).into_owned();
        let vl = usize::from(self.u16()?);
        Ok((name, self.take(vl)?))
    }
}

fn render_value(tag: u8, v: &[u8]) -> String {
    let int = |b: &[u8]| i32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    match tag {
        TAG_INTEGER | TAG_ENUM if v.len() == 4 => int(v).to_string(),
        TAG_BOOLEAN if v.len() == 1 => (v[0] != 0).to_string(),
        TAG_RANGE if v.len() == 8 => format!("{}-{}", int(&v[..4]), int(&v[4..])),
        TAG_RESOLUTION if v.len() == 9 => {
            let unit = match v[8] {
                3 => "dpi",
                4 => "dpcm",
                _ => "?",
            };
            format!("{}x{}{unit}", int(&v[..4]), int(&v[4..8]))
        }
        TAG_DATETIME => format!("dateTime[{}]", hex(v)),
        TAG_TEXT_WITH_LANG | TAG_NAME_WITH_LANG => String::from_utf8_lossy(v).into_owned(),
        0x10 => "unsupported".into(),
        0x12 => "unknown".into(),
        0x13 => "no-value".into(),
        0x40..=0x5F => String::from_utf8_lossy(v).into_owned(),
        _ => format!("[{}]", hex(v)),
    }
}

/// Parses a collection after its begCollection value (RFC 8010 section 3.1.6).
fn read_collection(r: &mut Reader<'_>) -> Result<String, SpikeError> {
    let mut members: Vec<(String, Vec<String>)> = Vec::new();
    loop {
        let tag = r.u8()?;
        let (_, value) = r.name_value()?;
        match tag {
            TAG_END_COLLECTION => break,
            TAG_MEMBER_NAME => {
                members.push((String::from_utf8_lossy(value).into_owned(), Vec::new()))
            }
            _ => {
                let rendered = if tag == TAG_BEG_COLLECTION {
                    read_collection(r)?
                } else {
                    render_value(tag, value)
                };
                let last = members
                    .last_mut()
                    .ok_or_else(|| ipp_err("member value without name"))?;
                last.1.push(rendered);
            }
        }
    }
    let inner: Vec<String> = members
        .iter()
        .map(|(n, v)| format!("{n}={}", v.join(",")))
        .collect();
    Ok(format!("{{{}}}", inner.join(" ")))
}

pub fn decode_response(buf: &[u8]) -> Result<Response, SpikeError> {
    let mut r = Reader { buf, pos: 0 };
    let version = (r.u8()?, r.u8()?);
    let status_code = r.u16()?;
    r.take(4)?;
    let mut attributes: Vec<Attribute> = Vec::new();
    let mut group = 0u8;
    loop {
        let tag = r.u8()?;
        if tag == TAG_END {
            break;
        }
        if tag < 0x10 {
            group = tag;
            continue;
        }
        let (name, value) = r.name_value()?;
        let rendered = if tag == TAG_BEG_COLLECTION {
            read_collection(&mut r)?
        } else {
            render_value(tag, value)
        };
        if name.is_empty() {
            let last = attributes
                .last_mut()
                .ok_or_else(|| ipp_err("additional value without attribute"))?;
            last.values.push(rendered);
        } else {
            attributes.push(Attribute {
                group,
                name,
                values: vec![rendered],
            });
        }
    }
    Ok(Response {
        version,
        status_code,
        attributes,
    })
}

/// Sends one HTTP POST with an IPP body and returns the HTTP status line and
/// the decoded body.
pub fn post(host: &str, path: &str, body: &[u8]) -> Result<(String, Vec<u8>), SpikeError> {
    let mut s = crate::net::connect(host, IPP_PORT)?;
    let header = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{IPP_PORT}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(header.as_bytes())
        .map_err(|e| SpikeError::io("Cannot send IPP request", e))?;
    s.write_all(body)
        .map_err(|e| SpikeError::io("Cannot send IPP request", e))?;
    s.set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| SpikeError::io("Cannot set read timeout", e))?;
    let mut resp = Vec::new();
    if let Err(e) = s.read_to_end(&mut resp)
        && resp.is_empty()
    {
        return Err(SpikeError::io("Cannot read IPP response", e));
    }
    let split = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| {
            SpikeError::Protocol("[http error]: Missing HTTP header terminator".into())
        })?;
    let head = String::from_utf8_lossy(&resp[..split]).into_owned();
    let mut payload = resp[split + 4..].to_vec();
    let status_line = head.lines().next().unwrap_or_default().to_owned();
    let lower = head.to_ascii_lowercase();
    if lower.contains("transfer-encoding: chunked") {
        payload = dechunk(&payload)?;
    }
    Ok((status_line, payload))
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, SpikeError> {
    let err = || SpikeError::Protocol("[http error]: Invalid chunked encoding".into());
    let mut out = Vec::new();
    loop {
        let eol = data.windows(2).position(|w| w == b"\r\n").ok_or_else(err)?;
        let size_str = String::from_utf8_lossy(&data[..eol]);
        let size = usize::from_str_radix(size_str.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| err())?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        out.extend_from_slice(data.get(..size).ok_or_else(err)?);
        data = data.get(size + 2..).ok_or_else(err)?;
    }
}

/// Returns the loaded tape width as a status width code (3.5 mm as 4), from
/// the IPP `media-ready` keyword, e.g. `roll_current_9x0mm`.
pub fn media_ready_width(host: &str) -> Result<u8, SpikeError> {
    let uri = format!("ipp://{host}:{IPP_PORT}/ipp/print");
    let body = encode_request(&uri, &["media-ready"]);
    let (status_line, payload) = post(host, "/ipp/print", &body)?;
    let resp = decode_response(&payload)?;
    let value = resp
        .attributes
        .iter()
        .find(|a| a.name == "media-ready")
        .and_then(|a| a.values.first())
        .ok_or_else(|| {
            SpikeError::Printer(format!("Missing IPP media-ready attribute ({status_line})"))
        })?;
    let mm = value
        .strip_prefix("roll_current_")
        .and_then(|r| r.split('x').next())
        .and_then(|w| w.parse::<f64>().ok())
        .ok_or_else(|| SpikeError::Printer(format!("Invalid IPP media-ready value `{value}`")))?;
    // 3.5 mm tape reports width code 4 in the raster status (p. 27).
    Ok(mm.round() as u8)
}
