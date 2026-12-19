//! Minimal IPP client: RFC 8010 message encoding, RFC 8011 operations, over
//! plain HTTP/1.1 (RFC 8010 section 4).
//!
//! Replies are untrusted: every read is bounds-checked, the response size,
//! value count and collection depth are limited, and each exchange has a
//! deadline.

pub mod client;
pub(crate) mod http;

use std::fmt;

use crate::error::{Error, Result};

pub use client::{Endpoint, requesting_user_name};

/// Default IPP port (RFC 8010 section 8.1).
pub const IPP_PORT: u16 = 631;

/// Largest accepted IPP response body. A Get-Printer-Attributes reply with
/// `media-col-database` of a CUPS queue with many sizes reaches a few
/// hundred KiB; the PT-P750W sends 5280 bytes for all attributes.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Largest number of attribute values outside collections in one response.
const MAX_VALUES: usize = 65_536;
/// Largest number of members, or values of one member, in one collection.
const MAX_MEMBERS: usize = 4096;
/// Deepest collection nesting; `media-col-database` nests two levels.
const MAX_DEPTH: usize = 8;

/// Operation ids (RFC 8011 section 5.4.15; CUPS extensions 0x4001,
/// 0x4002 from the CUPS IPP implementation notes).
pub mod op {
    pub const PRINT_JOB: u16 = 0x0002;
    pub const VALIDATE_JOB: u16 = 0x0004;
    pub const GET_JOB_ATTRIBUTES: u16 = 0x0009;
    pub const GET_PRINTER_ATTRIBUTES: u16 = 0x000B;
    pub const CUPS_GET_DEFAULT: u16 = 0x4001;
    pub const CUPS_GET_PRINTERS: u16 = 0x4002;
}

/// Delimiter tags (RFC 8010 section 3.5.1).
pub mod group {
    pub const OPERATION: u8 = 0x01;
    pub const JOB: u8 = 0x02;
    pub const END: u8 = 0x03;
    pub const PRINTER: u8 = 0x04;
    pub const UNSUPPORTED: u8 = 0x05;
}

/// Value tags (RFC 8010 section 3.5.2).
pub mod tag {
    pub const UNSUPPORTED: u8 = 0x10;
    pub const UNKNOWN: u8 = 0x12;
    pub const NO_VALUE: u8 = 0x13;
    pub const INTEGER: u8 = 0x21;
    pub const BOOLEAN: u8 = 0x22;
    pub const ENUM: u8 = 0x23;
    pub const OCTET_STRING: u8 = 0x30;
    pub const DATETIME: u8 = 0x31;
    pub const RESOLUTION: u8 = 0x32;
    pub const RANGE: u8 = 0x33;
    pub const BEG_COLLECTION: u8 = 0x34;
    pub const TEXT_WITH_LANG: u8 = 0x35;
    pub const NAME_WITH_LANG: u8 = 0x36;
    pub const END_COLLECTION: u8 = 0x37;
    pub const TEXT: u8 = 0x41;
    pub const NAME: u8 = 0x42;
    pub const KEYWORD: u8 = 0x44;
    pub const URI: u8 = 0x45;
    pub const URI_SCHEME: u8 = 0x46;
    pub const CHARSET: u8 = 0x47;
    pub const NATURAL_LANGUAGE: u8 = 0x48;
    pub const MIME_MEDIA_TYPE: u8 = 0x49;
    pub const MEMBER_NAME: u8 = 0x4A;
}

/// Resolution units (RFC 8011 section 5.1.16).
pub const UNIT_DPI: u8 = 3;
pub const UNIT_DPCM: u8 = 4;

/// One attribute value. String types keep their tag so that a decoded
/// message encodes back to the same bytes, except text and names with a
/// language, which decode to their text alone.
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
    /// textWithoutLanguage, or textWithLanguage without its language.
    Text(String),
    /// nameWithoutLanguage, or nameWithLanguage without its language.
    Name(String),
    Keyword(String),
    Uri(String),
    Charset(String),
    NaturalLanguage(String),
    MimeMediaType(String),
    /// uriScheme and other string types (0x40-0x5F).
    OtherString {
        tag: u8,
        value: String,
    },
    Collection(Vec<Member>),
    /// Out-of-band value (RFC 8010 section 3.5.2: unsupported, unknown,
    /// no-value, ...).
    OutOfBand(u8),
    /// octetString, dateTime, and values of unknown tag or wrong size.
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

impl Member {
    /// Returns a member with one value.
    pub fn new(name: &str, value: IppValue) -> Self {
        Self {
            name: name.to_owned(),
            values: vec![value],
        }
    }
}

impl IppValue {
    /// Returns the integer of an integer or enum value.
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Self::Integer(v) | Self::Enum(v) => Some(*v),
            _ => None,
        }
    }

    /// Returns the string of any string type.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s)
            | Self::Name(s)
            | Self::Keyword(s)
            | Self::Uri(s)
            | Self::Charset(s)
            | Self::NaturalLanguage(s)
            | Self::MimeMediaType(s)
            | Self::OtherString { value: s, .. } => Some(s),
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

    /// Returns the value tag on the wire (RFC 8010 section 3.5.2).
    pub fn tag(&self) -> u8 {
        match self {
            Self::Integer(_) => tag::INTEGER,
            Self::Boolean(_) => tag::BOOLEAN,
            Self::Enum(_) => tag::ENUM,
            Self::Range(..) => tag::RANGE,
            Self::Resolution { .. } => tag::RESOLUTION,
            Self::Text(_) => tag::TEXT,
            Self::Name(_) => tag::NAME,
            Self::Keyword(_) => tag::KEYWORD,
            Self::Uri(_) => tag::URI,
            Self::Charset(_) => tag::CHARSET,
            Self::NaturalLanguage(_) => tag::NATURAL_LANGUAGE,
            Self::MimeMediaType(_) => tag::MIME_MEDIA_TYPE,
            Self::OtherString { tag, .. } | Self::OutOfBand(tag) | Self::Other { tag, .. } => *tag,
            Self::Collection(_) => tag::BEG_COLLECTION,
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
                let unit = match *unit {
                    UNIT_DPI => "dpi",
                    UNIT_DPCM => "dpcm",
                    _ => "?",
                };
                write!(f, "{x}x{y}{unit}")
            }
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
            Self::OutOfBand(tag::UNSUPPORTED) => f.write_str("unsupported"),
            Self::OutOfBand(tag::UNKNOWN) => f.write_str("unknown"),
            Self::OutOfBand(tag::NO_VALUE) => f.write_str("no-value"),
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
            other => f.write_str(other.as_text().unwrap_or_default()),
        }
    }
}

/// One attribute with its values.
#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub name: String,
    pub values: Vec<IppValue>,
}

impl Attribute {
    /// Returns the string values; values of other types are skipped.
    pub fn strings(&self) -> impl Iterator<Item = &str> {
        self.values.iter().filter_map(IppValue::as_text)
    }
}

/// Attribute group: operation, job, printer or unsupported attributes.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// Delimiter tag, one of [`group`].
    pub tag: u8,
    pub attributes: Vec<Attribute>,
}

impl Group {
    /// Returns an empty group.
    pub fn new(tag: u8) -> Self {
        Self {
            tag,
            attributes: Vec::new(),
        }
    }

    /// Returns the attribute called `name`.
    pub fn get(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name == name)
    }

    /// Returns the first value of attribute `name`.
    pub fn first(&self, name: &str) -> Option<&IppValue> {
        self.get(name).and_then(|a| a.values.first())
    }

    /// Returns the first value of attribute `name` as a string.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.first(name).and_then(IppValue::as_text)
    }

    /// Returns the string values of attribute `name`; empty when absent.
    pub fn strings(&self, name: &str) -> Vec<String> {
        self.get(name)
            .map(|a| a.strings().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Appends attribute `name` with `values`.
    pub fn push(&mut self, name: &str, values: Vec<IppValue>) {
        self.attributes.push(Attribute {
            name: name.to_owned(),
            values,
        });
    }
}

/// IPP request or response (RFC 8010 section 3.1.1). `code` holds the
/// operation id of a request and the status code of a response.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub version: (u8, u8),
    pub code: u16,
    pub request_id: u32,
    pub groups: Vec<Group>,
}

impl Message {
    /// Returns an IPP/1.1 request with the operation attributes every
    /// request starts with (RFC 8011 section 4.1.4): charset, natural
    /// language and, when given, the target `printer-uri`.
    pub fn request(operation: u16, request_id: u32, printer_uri: Option<&str>) -> Self {
        let mut ops = Group::new(group::OPERATION);
        ops.push(
            "attributes-charset",
            vec![IppValue::Charset("utf-8".into())],
        );
        ops.push(
            "attributes-natural-language",
            vec![IppValue::NaturalLanguage("en".into())],
        );
        if let Some(uri) = printer_uri {
            ops.push("printer-uri", vec![IppValue::Uri(uri.to_owned())]);
        }
        Self {
            version: (1, 1),
            code: operation,
            request_id,
            groups: vec![ops],
        }
    }

    /// Returns the first group with `tag`, appending an empty one if there
    /// is none.
    pub fn group_mut(&mut self, tag: u8) -> &mut Group {
        let i = match self.groups.iter().position(|g| g.tag == tag) {
            Some(i) => i,
            None => {
                self.groups.push(Group::new(tag));
                self.groups.len() - 1
            }
        };
        &mut self.groups[i]
    }

    /// Returns the first group with `tag`.
    pub fn group(&self, tag: u8) -> Option<&Group> {
        self.groups.iter().find(|g| g.tag == tag)
    }

    /// Returns all groups with `tag`, e.g. one printer group per queue of a
    /// CUPS-Get-Printers reply.
    pub fn groups_of(&self, tag: u8) -> impl Iterator<Item = &Group> {
        self.groups.iter().filter(move |g| g.tag == tag)
    }

    /// Returns the first attribute called `name` in any group.
    pub fn get(&self, name: &str) -> Option<&Attribute> {
        self.groups.iter().find_map(|g| g.get(name))
    }

    /// Returns the first value of attribute `name` in any group.
    pub fn first(&self, name: &str) -> Option<&IppValue> {
        self.get(name).and_then(|a| a.values.first())
    }

    /// Tells whether the status code is in the successful range (RFC 8011
    /// appendix B.1.2: 0x0000-0x00FF).
    pub fn is_success(&self) -> bool {
        self.code <= 0x00FF
    }

    /// Returns the operation attribute `status-message`, if any.
    pub fn status_message(&self) -> Option<&str> {
        self.group(group::OPERATION)
            .and_then(|g| g.text("status-message"))
    }

    /// Encodes the message (RFC 8010 section 3.1).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.version.0, self.version.1];
        out.extend_from_slice(&self.code.to_be_bytes());
        out.extend_from_slice(&self.request_id.to_be_bytes());
        for g in &self.groups {
            out.push(g.tag);
            for a in &g.attributes {
                for (i, v) in a.values.iter().enumerate() {
                    // Additional values of an attribute have an empty name
                    // (RFC 8010 section 3.1.5).
                    let name = if i == 0 { a.name.as_str() } else { "" };
                    encode_value(&mut out, name, v);
                }
            }
        }
        out.push(group::END);
        out
    }
}

/// Returns `s` cut to at most `max` bytes on a char boundary.
pub(crate) fn truncate(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

fn push_raw(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    // Lengths are 16 bits on the wire; the values this crate sends are
    // short, so cutting off only guards against malformed output.
    let name = truncate(name, usize::from(u16::MAX));
    let value = &value[..value.len().min(usize::from(u16::MAX))];
    out.push(tag);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
}

fn encode_value(out: &mut Vec<u8>, name: &str, v: &IppValue) {
    let t = v.tag();
    match v {
        IppValue::Integer(n) | IppValue::Enum(n) => push_raw(out, t, name, &n.to_be_bytes()),
        IppValue::Boolean(b) => push_raw(out, t, name, &[u8::from(*b)]),
        IppValue::Range(a, b) => {
            let mut buf = a.to_be_bytes().to_vec();
            buf.extend_from_slice(&b.to_be_bytes());
            push_raw(out, t, name, &buf);
        }
        IppValue::Resolution { x, y, unit } => {
            let mut buf = x.to_be_bytes().to_vec();
            buf.extend_from_slice(&y.to_be_bytes());
            buf.push(*unit);
            push_raw(out, t, name, &buf);
        }
        IppValue::Collection(members) => {
            // RFC 8010 section 3.1.6: begCollection, then per member a
            // memberAttrName value and the member's values with empty
            // names, then endCollection.
            push_raw(out, tag::BEG_COLLECTION, name, b"");
            for m in members {
                push_raw(out, tag::MEMBER_NAME, "", m.name.as_bytes());
                for mv in &m.values {
                    encode_value(out, "", mv);
                }
            }
            push_raw(out, tag::END_COLLECTION, "", b"");
        }
        IppValue::OutOfBand(_) => push_raw(out, t, name, b""),
        IppValue::Other { bytes, .. } => push_raw(out, t, name, bytes),
        other => push_raw(out, t, name, other.as_text().unwrap_or_default().as_bytes()),
    }
}

fn err(what: impl fmt::Display) -> Error {
    Error::Ipp(format!("Invalid IPP message: {what}"))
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

fn text(v: &[u8]) -> String {
    String::from_utf8_lossy(v).into_owned()
}

fn decode_value(t: u8, v: &[u8]) -> IppValue {
    match t {
        tag::INTEGER if v.len() == 4 => IppValue::Integer(be_i32(v)),
        tag::ENUM if v.len() == 4 => IppValue::Enum(be_i32(v)),
        tag::BOOLEAN if v.len() == 1 => IppValue::Boolean(v[0] != 0),
        tag::RANGE if v.len() == 8 => IppValue::Range(be_i32(&v[..4]), be_i32(&v[4..])),
        tag::RESOLUTION if v.len() == 9 => IppValue::Resolution {
            x: be_i32(&v[..4]),
            y: be_i32(&v[4..8]),
            unit: v[8],
        },
        tag::TEXT_WITH_LANG | tag::NAME_WITH_LANG => {
            // RFC 8010 section 3.9: language length, language, text
            // length, text.
            let mut r = Reader { buf: v, pos: 0 };
            let s = r
                .u16()
                .and_then(|n| r.take(usize::from(n)))
                .and_then(|_| r.u16())
                .and_then(|n| r.take(usize::from(n)));
            match s {
                Ok(s) if t == tag::TEXT_WITH_LANG => IppValue::Text(text(s)),
                Ok(s) => IppValue::Name(text(s)),
                Err(_) => IppValue::Other {
                    tag: t,
                    bytes: v.to_vec(),
                },
            }
        }
        0x10..=0x1F => IppValue::OutOfBand(t),
        tag::TEXT => IppValue::Text(text(v)),
        tag::NAME => IppValue::Name(text(v)),
        tag::KEYWORD => IppValue::Keyword(text(v)),
        tag::URI => IppValue::Uri(text(v)),
        tag::CHARSET => IppValue::Charset(text(v)),
        tag::NATURAL_LANGUAGE => IppValue::NaturalLanguage(text(v)),
        tag::MIME_MEDIA_TYPE => IppValue::MimeMediaType(text(v)),
        0x40..=0x5F => IppValue::OtherString {
            tag: t,
            value: text(v),
        },
        _ => IppValue::Other {
            tag: t,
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
        let t = r.u8()?;
        let (_, value) = r.name_value()?;
        match t {
            tag::END_COLLECTION => break,
            tag::MEMBER_NAME => {
                if members.len() >= MAX_MEMBERS {
                    return Err(err("too many collection members"));
                }
                members.push(Member {
                    name: text(value),
                    values: Vec::new(),
                });
            }
            _ if t < 0x10 => return Err(err("delimiter tag inside collection")),
            _ => {
                let v = if t == tag::BEG_COLLECTION {
                    read_collection(r, depth + 1)?
                } else {
                    decode_value(t, value)
                };
                let last = members
                    .last_mut()
                    .ok_or_else(|| err("member value without name"))?;
                if last.values.len() >= MAX_MEMBERS {
                    return Err(err("too many values"));
                }
                last.values.push(v);
            }
        }
    }
    Ok(IppValue::Collection(members))
}

/// Decodes an IPP message, request or response (RFC 8010 section 3.1).
/// Bytes after the end-of-attributes tag are ignored.
pub fn decode(buf: &[u8]) -> Result<Message> {
    if buf.len() > MAX_BODY {
        return Err(err(format!("{} bytes, limit {MAX_BODY}", buf.len())));
    }
    decode_prefix(buf).map(|(m, _)| m)
}

/// Decodes a request body: the IPP message and the document data after it
/// (RFC 8010 section 3.1.1). Only the message counts against the size
/// limit.
pub fn decode_request(buf: &[u8]) -> Result<(Message, &[u8])> {
    let (m, len) = decode_prefix(buf)?;
    if len > MAX_BODY {
        return Err(err(format!("{len} bytes, limit {MAX_BODY}")));
    }
    Ok((m, &buf[len..]))
}

/// Decodes one message from the start of `buf`; returns it with its
/// length.
fn decode_prefix(buf: &[u8]) -> Result<(Message, usize)> {
    let mut r = Reader { buf, pos: 0 };
    let version = (r.u8()?, r.u8()?);
    let code = r.u16()?;
    let id = r.take(4)?;
    let request_id = u32::from_be_bytes([id[0], id[1], id[2], id[3]]);
    let mut groups: Vec<Group> = Vec::new();
    let mut values = 0usize;
    loop {
        let t = r.u8()?;
        if t == group::END {
            break;
        }
        if t < 0x10 {
            // Every delimiter tag starts a new group, also one with the tag
            // of the previous group (one printer group per queue).
            groups.push(Group::new(t));
            continue;
        }
        let g = groups
            .last_mut()
            .ok_or_else(|| err("attribute before first group"))?;
        values += 1;
        if values > MAX_VALUES {
            return Err(err("too many attributes"));
        }
        let (name, value) = r.name_value()?;
        let v = match t {
            tag::BEG_COLLECTION => read_collection(&mut r, 1)?,
            tag::END_COLLECTION | tag::MEMBER_NAME => {
                return Err(err(format!("tag {t:02X}h outside collection")));
            }
            _ => decode_value(t, value),
        };
        if name.is_empty() {
            g.attributes
                .last_mut()
                .ok_or_else(|| err("additional value without attribute"))?
                .values
                .push(v);
        } else {
            g.attributes.push(Attribute {
                name,
                values: vec![v],
            });
        }
    }
    let m = Message {
        version,
        code,
        request_id,
        groups,
    };
    Ok((m, r.pos))
}

/// Returns the keyword of a status code (RFC 8011 appendix B.1).
pub fn status_name(code: u16) -> Option<&'static str> {
    Some(match code {
        0x0000 => "successful-ok",
        0x0001 => "successful-ok-ignored-or-substituted-attributes",
        0x0002 => "successful-ok-conflicting-attributes",
        0x0400 => "client-error-bad-request",
        0x0401 => "client-error-forbidden",
        0x0402 => "client-error-not-authenticated",
        0x0403 => "client-error-not-authorized",
        0x0404 => "client-error-not-possible",
        0x0405 => "client-error-timeout",
        0x0406 => "client-error-not-found",
        0x0407 => "client-error-gone",
        0x0408 => "client-error-request-entity-too-large",
        0x0409 => "client-error-request-value-too-long",
        0x040A => "client-error-document-format-not-supported",
        0x040B => "client-error-attributes-or-values-not-supported",
        0x040C => "client-error-uri-scheme-not-supported",
        0x040D => "client-error-charset-not-supported",
        0x040E => "client-error-conflicting-attributes",
        0x040F => "client-error-compression-not-supported",
        0x0410 => "client-error-compression-error",
        0x0411 => "client-error-document-format-error",
        0x0412 => "client-error-document-access-error",
        0x0500 => "server-error-internal-error",
        0x0501 => "server-error-operation-not-supported",
        0x0502 => "server-error-service-unavailable",
        0x0503 => "server-error-version-not-supported",
        0x0504 => "server-error-device-error",
        0x0505 => "server-error-temporary-error",
        0x0506 => "server-error-not-accepting-jobs",
        0x0507 => "server-error-busy",
        0x0508 => "server-error-job-canceled",
        0x0509 => "server-error-multiple-document-jobs-not-supported",
        _ => return None,
    })
}

/// Status codes the job flow reacts to (RFC 8011 appendix B.1).
pub mod status {
    pub const NOT_FOUND: u16 = 0x0406;
    pub const ATTRIBUTES_NOT_SUPPORTED: u16 = 0x040B;
    pub const CONFLICTING_ATTRIBUTES: u16 = 0x040E;
    pub const OPERATION_NOT_SUPPORTED: u16 = 0x0501;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a response with the given attribute bytes in a printer group.
    fn response(attrs: &[u8]) -> Vec<u8> {
        let mut out = vec![1, 1, 0, 0, 0, 0, 0, 1, group::OPERATION];
        push_raw(&mut out, tag::CHARSET, "attributes-charset", b"utf-8");
        out.push(group::PRINTER);
        out.extend_from_slice(attrs);
        out.push(group::END);
        out
    }

    fn sample_attrs() -> Vec<u8> {
        let mut a = Vec::new();
        push_raw(&mut a, tag::ENUM, "printer-state", &5i32.to_be_bytes());
        push_raw(&mut a, tag::KEYWORD, "printer-state-reasons", b"cover-open");
        push_raw(&mut a, tag::KEYWORD, "", b"media-low-warning");
        push_raw(&mut a, tag::BEG_COLLECTION, "media-col-ready", b"");
        push_raw(&mut a, tag::MEMBER_NAME, "", b"media-size");
        push_raw(&mut a, tag::BEG_COLLECTION, "", b"");
        push_raw(&mut a, tag::MEMBER_NAME, "", b"x-dimension");
        push_raw(&mut a, tag::INTEGER, "", &1200i32.to_be_bytes());
        push_raw(&mut a, tag::END_COLLECTION, "", b"");
        push_raw(&mut a, tag::END_COLLECTION, "", b"");
        push_raw(
            &mut a,
            tag::RANGE,
            "copies-supported",
            &[0, 0, 0, 1, 0, 0, 0, 9],
        );
        push_raw(
            &mut a,
            tag::RESOLUTION,
            "printer-resolution-default",
            &[0, 0, 2, 0x58, 0, 0, 2, 0x58, 3],
        );
        push_raw(
            &mut a,
            tag::TEXT_WITH_LANG,
            "printer-info",
            &[0, 2, b'e', b'n', 0, 2, b'h', b'i'],
        );
        a
    }

    #[test]
    fn decodes_values_and_groups() {
        let m = decode(&response(&sample_attrs())).unwrap();
        assert_eq!(m.groups.len(), 2);
        let p = m.group(group::PRINTER).unwrap();
        assert_eq!(p.first("printer-state"), Some(&IppValue::Enum(5)));
        assert_eq!(
            p.strings("printer-state-reasons"),
            ["cover-open", "media-low-warning"]
        );
        assert_eq!(
            m.first("media-col-ready").unwrap().to_string(),
            "{media-size={x-dimension=1200}}"
        );
        assert_eq!(p.first("copies-supported"), Some(&IppValue::Range(1, 9)));
        assert_eq!(
            p.first("printer-resolution-default").unwrap().to_string(),
            "600x600dpi"
        );
        assert_eq!(p.text("printer-info"), Some("hi"));
    }

    #[test]
    fn encode_decode_round_trip() {
        let mut m = Message::request(op::PRINT_JOB, 7, Some("ipp://h:631/ipp/print"));
        m.group_mut(group::OPERATION).push(
            "requested-attributes",
            vec![IppValue::Keyword("a".into()), IppValue::Keyword("b".into())],
        );
        m.group_mut(group::JOB).push(
            "media-col",
            vec![IppValue::Collection(vec![
                Member::new(
                    "media-size",
                    IppValue::Collection(vec![
                        Member::new("x-dimension", IppValue::Integer(21000)),
                        Member::new("y-dimension", IppValue::Integer(29700)),
                    ]),
                ),
                Member::new("media-top-margin", IppValue::Integer(500)),
            ])],
        );
        m.group_mut(group::JOB).push(
            "x",
            vec![
                IppValue::Boolean(true),
                IppValue::Range(-1, 5),
                IppValue::Resolution {
                    x: 300,
                    y: 600,
                    unit: UNIT_DPI,
                },
                IppValue::OutOfBand(tag::NO_VALUE),
                IppValue::Name("n".into()),
                IppValue::Text("t".into()),
                IppValue::MimeMediaType("application/pdf".into()),
            ],
        );
        let bytes = m.encode();
        let back = decode(&bytes).unwrap();
        assert_eq!(back, m);
        assert_eq!(back.encode(), bytes);
        assert_eq!(&bytes[..8], &[1, 1, 0, 2, 0, 0, 0, 7]);
    }

    #[test]
    fn encodes_collection_per_rfc8010() {
        let mut m = Message {
            version: (1, 1),
            code: 0,
            request_id: 1,
            groups: vec![Group::new(group::JOB)],
        };
        m.groups[0].push(
            "c",
            vec![IppValue::Collection(vec![Member::new(
                "m",
                IppValue::Integer(1),
            )])],
        );
        let want: &[u8] = &[
            1, 1, 0, 0, 0, 0, 0, 1, 0x02, // header, job group
            0x34, 0, 1, b'c', 0, 0, // begCollection "c"
            0x4A, 0, 0, 0, 1, b'm', // memberAttrName "m"
            0x21, 0, 0, 0, 4, 0, 0, 0, 1, // integer 1
            0x37, 0, 0, 0, 0, // endCollection
            0x03,
        ];
        assert_eq!(m.encode(), want);
    }

    #[test]
    fn repeated_group_tags_stay_separate() {
        let mut out = vec![1, 1, 0, 0, 0, 0, 0, 1, group::OPERATION];
        push_raw(&mut out, tag::CHARSET, "attributes-charset", b"utf-8");
        for name in [b"a".as_slice(), b"b"] {
            out.push(group::PRINTER);
            push_raw(&mut out, tag::NAME, "printer-name", name);
        }
        out.push(group::END);
        let m = decode(&out).unwrap();
        let names: Vec<_> = m
            .groups_of(group::PRINTER)
            .filter_map(|g| g.text("printer-name"))
            .collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn every_truncation_fails_cleanly() {
        let full = response(&sample_attrs());
        for n in 0..full.len() {
            assert!(decode(&full[..n]).is_err(), "prefix {n}");
        }
    }

    #[test]
    fn rejects_malformed() {
        // Member value without member name.
        let mut a = Vec::new();
        push_raw(&mut a, tag::BEG_COLLECTION, "c", b"");
        push_raw(&mut a, tag::INTEGER, "", &1i32.to_be_bytes());
        assert!(decode(&response(&a)).is_err());
        // Additional value first.
        let mut r = vec![1, 1, 0, 0, 0, 0, 0, 1, 0x04];
        push_raw(&mut r, tag::KEYWORD, "", b"x");
        r.push(group::END);
        assert!(decode(&r).is_err());
        // Attribute before any group.
        let mut r = vec![1, 1, 0, 0, 0, 0, 0, 1];
        push_raw(&mut r, tag::KEYWORD, "k", b"x");
        r.push(group::END);
        assert!(decode(&r).is_err());
        // Deep nesting.
        let mut a = Vec::new();
        push_raw(&mut a, tag::BEG_COLLECTION, "c", b"");
        for _ in 0..20 {
            push_raw(&mut a, tag::MEMBER_NAME, "", b"m");
            push_raw(&mut a, tag::BEG_COLLECTION, "", b"");
        }
        let e = decode(&response(&a)).unwrap_err();
        assert!(e.to_string().contains("nested too deep"), "{e}");
        // Stray end of collection.
        let mut a = Vec::new();
        push_raw(&mut a, tag::END_COLLECTION, "x", b"");
        assert!(decode(&response(&a)).is_err());
        // Wrong value sizes decode as opaque values, not panics.
        let mut a = Vec::new();
        push_raw(&mut a, tag::ENUM, "printer-state", &[1, 2]);
        push_raw(&mut a, tag::TEXT_WITH_LANG, "msg", &[0, 9, b'x']);
        let m = decode(&response(&a)).unwrap();
        assert!(matches!(
            m.first("printer-state"),
            Some(IppValue::Other { tag: 0x23, .. })
        ));
        // Oversized body.
        let e = decode(&vec![0; MAX_BODY + 1]).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("[ipp error]: Invalid IPP message: "),
            "{e}"
        );
    }

    #[test]
    fn splits_request_and_document() {
        let m = Message::request(op::PRINT_JOB, 3, Some("ipp://h:631/ipp/print"));
        let mut body = m.encode();
        body.extend_from_slice(b"RaS2data");
        let (back, doc) = decode_request(&body).unwrap();
        assert_eq!(back, m);
        assert_eq!(doc, b"RaS2data");
    }

    #[test]
    fn status_names() {
        assert_eq!(
            status_name(0x040A),
            Some("client-error-document-format-not-supported")
        );
        assert_eq!(status_name(0x0507), Some("server-error-busy"));
        assert_eq!(status_name(0x0777), None);
    }
}
