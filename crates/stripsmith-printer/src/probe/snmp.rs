//! Minimal SNMPv1/v2c client (RFC 1157, RFC 3416) for the Host Resources
//! MIB (RFC 2790) and Printer MIB (RFC 3805) status objects.
//!
//! Replies are untrusted: BER parsing is bounds-checked, lengths are limited
//! to the datagram, integers to 8 bytes and OID arcs to 32 bits.

use std::fmt;
use std::net::UdpSocket;
use std::time::Duration;

use super::{PrinterState, ProbeResult, ProbeSource, width_from_media_name};
use stripsmith_model::DeviceProfile;

use crate::brother::status::Status;
use crate::error::{Error, Result};
use crate::transport::resolve;

pub const SNMP_PORT: u16 = 161;
const ATTEMPTS: u32 = 2;
const MAX_DATAGRAM: usize = 65_507;

const TAG_INTEGER: u8 = 0x02;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_NULL: u8 = 0x05;
const TAG_OID: u8 = 0x06;
const TAG_SEQUENCE: u8 = 0x30;
pub const PDU_GET: u8 = 0xA0;
pub const PDU_GET_NEXT: u8 = 0xA1;
const PDU_RESPONSE: u8 = 0xA2;

/// hrDeviceStatus.1 (RFC 2790): 1 unknown, 2 running, 3 warning, 4
/// testing, 5 down.
pub const HR_DEVICE_STATUS: &str = "1.3.6.1.2.1.25.3.2.1.5.1";
/// hrPrinterStatus.1 (RFC 2790): 1 other, 2 unknown, 3 idle, 4 printing,
/// 5 warmup.
pub const HR_PRINTER_STATUS: &str = "1.3.6.1.2.1.25.3.5.1.1.1";
/// hrPrinterDetectedErrorState.1 (RFC 2790): bit string.
pub const HR_PRINTER_ERRORS: &str = "1.3.6.1.2.1.25.3.5.1.2.1";
/// prtInputMediaName.1.1 (RFC 3805), e.g. `9mm(0.35")` on the PT-P750W.
pub const PRT_INPUT_MEDIA_NAME: &str = "1.3.6.1.2.1.43.8.2.1.12.1.1";
/// Brother private OID holding the 32-byte raster status block (manual
/// pp. 23–30, the `ESC i S` reply format); found by a full walk of a
/// PT-P750W (plan.md "Cassette detection over SNMP").
pub const BROTHER_STATUS_BLOCK: &str = "1.3.6.1.4.1.2435.3.3.9.1.6.1.0";

/// SNMP message version field: 0 for v1, 1 for v2c.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    V1 = 0,
    V2c = 1,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Integer(i64),
    OctetString(Vec<u8>),
    Null,
    Oid(Vec<u32>),
    IpAddress(Vec<u8>),
    Counter32(u64),
    Gauge32(u64),
    TimeTicks(u64),
    Counter64(u64),
    NoSuchObject,
    NoSuchInstance,
    EndOfMibView,
    Other(u8, Vec<u8>),
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Integer(v) => write!(f, "INTEGER {v}"),
            Value::OctetString(b) => {
                let printable = b
                    .iter()
                    .all(|&c| c == b'\n' || c == b'\r' || c == b'\t' || (0x20..0x7F).contains(&c));
                if printable && !b.is_empty() {
                    write!(f, "STRING {:?}", String::from_utf8_lossy(b))
                } else {
                    write!(f, "HEX [{}]", hex(b))
                }
            }
            Value::Null => write!(f, "NULL"),
            Value::Oid(o) => write!(f, "OID {}", oid_str(o)),
            Value::IpAddress(b) => write!(
                f,
                "IpAddress {}",
                b.iter().map(u8::to_string).collect::<Vec<_>>().join(".")
            ),
            Value::Counter32(v) => write!(f, "Counter32 {v}"),
            Value::Gauge32(v) => write!(f, "Gauge32 {v}"),
            Value::TimeTicks(v) => write!(f, "TimeTicks {v} ({:.1} s)", *v as f64 / 100.0),
            Value::Counter64(v) => write!(f, "Counter64 {v}"),
            Value::NoSuchObject => write!(f, "noSuchObject"),
            Value::NoSuchInstance => write!(f, "noSuchInstance"),
            Value::EndOfMibView => write!(f, "endOfMibView"),
            Value::Other(t, b) => write!(f, "tag {t:02X}h [{}]", hex(b)),
        }
    }
}

/// Formats an OID in dotted form.
pub fn oid_str(o: &[u32]) -> String {
    o.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

/// Parses a dotted OID with at least two arcs.
pub fn parse_oid(s: &str) -> Result<Vec<u32>> {
    let arcs = s
        .trim_start_matches('.')
        .split('.')
        .map(str::parse)
        .collect::<std::result::Result<Vec<u32>, _>>()
        .map_err(|_| Error::Probe(format!("Invalid OID `{s}`")))?;
    if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] >= 40) {
        return Err(Error::Probe(format!("Invalid OID `{s}`")));
    }
    Ok(arcs)
}

fn encode_len(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    encode_len(content.len(), &mut out);
    out.extend_from_slice(content);
    out
}

fn encode_int(v: i64) -> Vec<u8> {
    let bytes = v.to_be_bytes();
    let mut start = 0;
    // Drop redundant leading sign bytes, keeping the sign bit correct.
    while start < 7
        && ((bytes[start] == 0x00 && bytes[start + 1] & 0x80 == 0)
            || (bytes[start] == 0xFF && bytes[start + 1] & 0x80 != 0))
    {
        start += 1;
    }
    tlv(TAG_INTEGER, &bytes[start..])
}

/// Encodes an OID from [`parse_oid`] (X.690 section 8.19).
fn encode_oid(arcs: &[u32]) -> Vec<u8> {
    let mut content = Vec::new();
    let mut push_arc = |arc: u64| {
        let mut groups = vec![(arc & 0x7F) as u8];
        let mut v = arc >> 7;
        while v > 0 {
            groups.push(0x80 | (v & 0x7F) as u8);
            v >>= 7;
        }
        content.extend(groups.iter().rev());
    };
    push_arc(u64::from(arcs[0]) * 40 + u64::from(arcs[1]));
    for &arc in &arcs[2..] {
        push_arc(u64::from(arc));
    }
    tlv(TAG_OID, &content)
}

/// Encodes a GET or GETNEXT message for `oids`.
pub fn encode_request(
    version: Version,
    community: &str,
    pdu: u8,
    request_id: i64,
    oids: &[Vec<u32>],
) -> Vec<u8> {
    let mut varbinds = Vec::new();
    for o in oids {
        let mut vb = encode_oid(o);
        vb.extend(tlv(TAG_NULL, &[]));
        varbinds.extend(tlv(TAG_SEQUENCE, &vb));
    }
    let mut body = encode_int(request_id);
    body.extend(encode_int(0));
    body.extend(encode_int(0));
    body.extend(tlv(TAG_SEQUENCE, &varbinds));
    let mut msg = encode_int(version as i64);
    msg.extend(tlv(TAG_OCTET_STRING, community.as_bytes()));
    msg.extend(tlv(pdu, &body));
    tlv(TAG_SEQUENCE, &msg)
}

fn ber_err(what: &str) -> Error {
    Error::Probe(format!("Invalid SNMP response: {what}"))
}

/// Splits one TLV off the front of `buf`: (tag, content, rest).
fn read_tlv(buf: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    let (&tag, rest) = buf.split_first().ok_or_else(|| ber_err("missing tag"))?;
    let (&first, rest) = rest
        .split_first()
        .ok_or_else(|| ber_err("missing length"))?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7F);
        if n == 0 || n > 4 || rest.len() < n {
            return Err(ber_err("unsupported length form"));
        }
        let len = rest[..n]
            .iter()
            .fold(0usize, |a, &b| (a << 8) | usize::from(b));
        (len, &rest[n..])
    };
    if rest.len() < len {
        return Err(ber_err("content exceeds message"));
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

fn expect_tlv<'a>(buf: &'a [u8], tag: u8, what: &str) -> Result<(&'a [u8], &'a [u8])> {
    let (t, c, rest) = read_tlv(buf)?;
    if t != tag {
        return Err(ber_err(&format!(
            "{what} has tag {t:02X}h, expected {tag:02X}h"
        )));
    }
    Ok((c, rest))
}

fn decode_int(c: &[u8]) -> Result<i64> {
    if c.is_empty() || c.len() > 8 {
        return Err(ber_err("INTEGER of invalid size"));
    }
    let mut v: i64 = if c[0] & 0x80 != 0 { -1 } else { 0 };
    for &b in c {
        v = (v << 8) | i64::from(b);
    }
    Ok(v)
}

fn decode_uint(c: &[u8]) -> Result<u64> {
    // Counter64 may carry a leading zero byte for the sign.
    let c = match c {
        [0, rest @ ..] if rest.len() == 8 => rest,
        _ => c,
    };
    if c.len() > 8 {
        return Err(ber_err("unsigned value of invalid size"));
    }
    Ok(c.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b)))
}

fn decode_oid(c: &[u8]) -> Result<Vec<u32>> {
    let mut arcs = Vec::new();
    let mut v = 0u64;
    let mut first = true;
    for &b in c {
        v = (v << 7) | u64::from(b & 0x7F);
        if v > u64::from(u32::MAX) + 80 {
            return Err(ber_err("OID arc too large"));
        }
        if b & 0x80 == 0 {
            if first {
                // X.690 section 8.19.4: the first subidentifier holds two arcs.
                let (a, b) = match v {
                    0..40 => (0, v),
                    40..80 => (1, v - 40),
                    _ => (2, v - 80),
                };
                arcs.push(a as u32);
                arcs.push(u32::try_from(b).map_err(|_| ber_err("OID arc too large"))?);
                first = false;
            } else {
                arcs.push(u32::try_from(v).map_err(|_| ber_err("OID arc too large"))?);
            }
            v = 0;
        }
    }
    if c.last().is_some_and(|b| b & 0x80 != 0) {
        return Err(ber_err("truncated OID"));
    }
    Ok(arcs)
}

fn decode_value(tag: u8, c: &[u8]) -> Result<Value> {
    Ok(match tag {
        TAG_INTEGER => Value::Integer(decode_int(c)?),
        TAG_OCTET_STRING => Value::OctetString(c.to_vec()),
        TAG_NULL => Value::Null,
        TAG_OID => Value::Oid(decode_oid(c)?),
        // RFC 3416 section 3: application-wide types.
        0x40 => Value::IpAddress(c.to_vec()),
        0x41 => Value::Counter32(decode_uint(c)?),
        0x42 => Value::Gauge32(decode_uint(c)?),
        0x43 => Value::TimeTicks(decode_uint(c)?),
        0x46 => Value::Counter64(decode_uint(c)?),
        // RFC 3416 section 3: exceptions in Response-PDU varbinds.
        0x80 => Value::NoSuchObject,
        0x81 => Value::NoSuchInstance,
        0x82 => Value::EndOfMibView,
        other => Value::Other(other, c.to_vec()),
    })
}

/// One OID with its value.
pub type VarBind = (Vec<u32>, Value);

/// Decoded Response-PDU.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub request_id: i64,
    pub error_status: i64,
    pub error_index: i64,
    pub varbinds: Vec<VarBind>,
}

impl Response {
    /// Returns the value of `oid`, skipping exceptions.
    pub fn value(&self, oid: &[u32]) -> Option<&Value> {
        self.varbinds
            .iter()
            .find(|(o, _)| o == oid)
            .map(|(_, v)| v)
            .filter(|v| {
                !matches!(
                    v,
                    Value::NoSuchObject | Value::NoSuchInstance | Value::EndOfMibView
                )
            })
    }
}

/// Decodes an SNMP message carrying a Response-PDU.
pub fn decode_response(buf: &[u8]) -> Result<Response> {
    let (msg, _) = expect_tlv(buf, TAG_SEQUENCE, "message")?;
    let (_, rest) = expect_tlv(msg, TAG_INTEGER, "version")?;
    let (_, rest) = expect_tlv(rest, TAG_OCTET_STRING, "community")?;
    let (pdu, body, _) = read_tlv(rest)?;
    if pdu != PDU_RESPONSE {
        return Err(ber_err(&format!("unexpected PDU type {pdu:02X}h")));
    }
    let (rid, rest) = expect_tlv(body, TAG_INTEGER, "request-id")?;
    let (es, rest) = expect_tlv(rest, TAG_INTEGER, "error-status")?;
    let (ei, rest) = expect_tlv(rest, TAG_INTEGER, "error-index")?;
    let (mut list, _) = expect_tlv(rest, TAG_SEQUENCE, "varbind list")?;
    let mut varbinds = Vec::new();
    while !list.is_empty() {
        let (vb, next) = expect_tlv(list, TAG_SEQUENCE, "varbind")?;
        list = next;
        let (name, rest) = expect_tlv(vb, TAG_OID, "varbind name")?;
        let (vtag, value, _) = read_tlv(rest)?;
        varbinds.push((decode_oid(name)?, decode_value(vtag, value)?));
    }
    Ok(Response {
        request_id: decode_int(rid)?,
        error_status: decode_int(es)?,
        error_index: decode_int(ei)?,
        varbinds,
    })
}

/// UDP SNMP client bound to one agent.
#[derive(Debug)]
pub struct Client {
    socket: UdpSocket,
    pub version: Version,
    community: String,
    next_id: i64,
}

impl Client {
    /// Opens a UDP socket to `host:161`; each attempt waits `timeout`.
    pub fn new(host: &str, community: &str, version: Version, timeout: Duration) -> Result<Self> {
        let addr = resolve(host, SNMP_PORT)?;
        let bind = if addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let socket = UdpSocket::bind(bind).map_err(|e| Error::io("Cannot bind UDP socket", e))?;
        socket
            .connect(addr)
            .map_err(|e| Error::io(format!("Cannot connect UDP socket to {addr}"), e))?;
        socket
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
            .map_err(|e| Error::io("Cannot set read timeout", e))?;
        Ok(Self {
            socket,
            version,
            community: community.to_owned(),
            next_id: 0x5100,
        })
    }

    /// Sends a request and returns the raw reply datagram that carries the
    /// same request id.
    pub fn request_raw(&mut self, pdu: u8, oids: &[Vec<u32>]) -> Result<Vec<u8>> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = encode_request(self.version, &self.community, pdu, id, oids);
        let mut buf = vec![0u8; MAX_DATAGRAM];
        let mut last_err = None;
        for _ in 0..ATTEMPTS {
            self.socket
                .send(&msg)
                .map_err(|e| Error::io("Cannot send SNMP request", e))?;
            loop {
                match self.socket.recv(&mut buf) {
                    Ok(n) => {
                        // Stale replies to earlier attempts and garbage are
                        // skipped; the read timeout ends the wait.
                        if decode_response(&buf[..n]).is_ok_and(|r| r.request_id == id) {
                            return Ok(buf[..n].to_vec());
                        }
                    }
                    Err(e) => {
                        last_err = Some(e);
                        break;
                    }
                }
            }
        }
        Err(Error::io(
            format!(
                "Missing SNMP reply ({:?}, {ATTEMPTS} attempts)",
                self.version
            ),
            last_err.unwrap_or_else(|| std::io::ErrorKind::TimedOut.into()),
        ))
    }

    fn request(&mut self, pdu: u8, oids: &[Vec<u32>]) -> Result<Response> {
        decode_response(&self.request_raw(pdu, oids)?)
    }

    /// Sends one GET for all `oids`.
    pub fn get(&mut self, oids: &[Vec<u32>]) -> Result<Response> {
        self.request(PDU_GET, oids)
    }

    pub fn get_next(&mut self, oid: &[u32]) -> Result<Response> {
        self.request(PDU_GET_NEXT, &[oid.to_vec()])
    }

    /// Walks `prefix` with GETNEXT, returning at most `limit` varbinds and
    /// whether the subtree ended before the limit.
    pub fn walk(&mut self, prefix: &[u32], limit: usize) -> Result<(Vec<VarBind>, bool)> {
        let mut out = Vec::new();
        let mut cur = prefix.to_vec();
        while out.len() < limit {
            let resp = self.get_next(&cur)?;
            // v1 agents signal the end of the MIB with noSuchName (2).
            if resp.error_status != 0 {
                return Ok((out, true));
            }
            let Some((oid, value)) = resp.varbinds.into_iter().next() else {
                return Ok((out, true));
            };
            if value == Value::EndOfMibView || !oid.starts_with(prefix) || oid <= cur {
                return Ok((out, true));
            }
            cur.clone_from(&oid);
            out.push((oid, value));
        }
        Ok((out, false))
    }
}

/// OIDs of the status GET, in request order.
pub fn status_oids() -> Vec<Vec<u32>> {
    [
        HR_DEVICE_STATUS,
        HR_PRINTER_STATUS,
        HR_PRINTER_ERRORS,
        PRT_INPUT_MEDIA_NAME,
    ]
    .iter()
    .map(|o| parse_oid(o).expect("static OID"))
    .collect()
}

/// OIDs of the SNMP fallback probe: [`status_oids`] plus the status block.
pub fn probe_oids() -> Vec<Vec<u32>> {
    let mut oids = status_oids();
    oids.push(parse_oid(BROTHER_STATUS_BLOCK).expect("static OID"));
    oids
}

/// Decodes the status block varbind of `resp`. `Ok(None)` when the agent
/// has no such object or the response lacks it.
pub fn status_block_from_response(resp: &Response) -> Result<Option<Status>> {
    let oid = parse_oid(BROTHER_STATUS_BLOCK).expect("static OID");
    match resp.value(&oid) {
        None => Ok(None),
        Some(Value::OctetString(b)) => Status::decode(b)
            .map(Some)
            .map_err(|e| Error::Probe(format!("Invalid status block: {e}"))),
        Some(other) => Err(Error::Probe(format!(
            "Invalid status block: expected octet string, got {other}"
        ))),
    }
}

/// Reads the raster status block with one SNMP v2c GET.
pub fn read_status_block(host: &str, community: &str, timeout: Duration) -> Result<Option<Status>> {
    let mut c = Client::new(host, community, Version::V2c, timeout)?;
    let oid = parse_oid(BROTHER_STATUS_BLOCK).expect("static OID");
    let resp = c.get(&[oid])?;
    if resp.error_status != 0 {
        return Ok(None);
    }
    status_block_from_response(&resp)
}

/// IPP reason keyword for each hrPrinterDetectedErrorState bit (RFC 2790:
/// bit 0 is the MSB of the first byte), and whether it stops printing.
const ERROR_BITS: [(&str, bool); 15] = [
    ("media-low", false),
    ("media-empty", true),
    ("toner-low", false),
    ("toner-empty", true),
    ("door-open", true),
    ("media-jam", true),
    ("offline", true),
    ("service-requested", false),
    ("input-tray-missing", true),
    ("output-tray-missing", true),
    ("marker-supply-missing", true),
    ("output-area-almost-full", false),
    ("output-area-full", true),
    ("input-tray-empty", true),
    ("overdue-preventive-maintenance", false),
];

/// Turns a status GET reply into a probe result. A status block in the
/// reply ([`probe_oids`]) adds the cassette; a malformed one is dropped.
pub fn status_from_response(resp: &Response) -> Result<ProbeResult> {
    status_from_response_for(resp, None)
}

/// Turns a status GET reply into a probe result like
/// [`status_from_response`], reading a status block of an unknown model
/// with `fallback`, the configured model.
pub fn status_from_response_for(
    resp: &Response,
    fallback: Option<&DeviceProfile>,
) -> Result<ProbeResult> {
    if resp.error_status != 0 {
        return Err(Error::Probe(format!(
            "SNMP error-status {} at index {}",
            resp.error_status, resp.error_index
        )));
    }
    let oids = status_oids();
    let int = |i: usize| match resp.value(&oids[i]) {
        Some(Value::Integer(v)) => Some(*v),
        _ => None,
    };
    let mut reasons = Vec::new();
    let mut blocked = false;
    if let Some(Value::OctetString(bits)) = resp.value(&oids[2]) {
        for (i, (name, blocks)) in ERROR_BITS.iter().enumerate() {
            if bits.get(i / 8).is_some_and(|b| b & (0x80 >> (i % 8)) != 0) {
                reasons.push((*name).to_owned());
                blocked |= blocks;
            }
        }
    }
    let state = match (int(0), int(1)) {
        (Some(5), _) => PrinterState::Stopped,
        _ if blocked => PrinterState::Stopped,
        (_, Some(3)) => PrinterState::Idle,
        (_, Some(4 | 5)) => PrinterState::Processing,
        _ => PrinterState::Unknown,
    };
    let media_name = match resp.value(&oids[3]) {
        Some(Value::OctetString(b)) if !b.is_empty() => {
            Some(String::from_utf8_lossy(b).into_owned())
        }
        _ => None,
    };
    Ok(ProbeResult {
        state,
        reasons,
        loaded_width_mm: media_name.as_deref().and_then(width_from_media_name),
        media_name,
        source: ProbeSource::Snmp,
        cassette: None,
        loaded_tape: None,
        make_and_model: None,
    }
    .with_cassette_for(status_block_from_response(resp).ok().flatten(), fallback))
}

/// Reads printer state, loaded media and the status block with one SNMP
/// v2c GET; `fallback` reads a block of an unknown model.
pub fn probe(
    host: &str,
    community: &str,
    timeout: Duration,
    fallback: Option<&DeviceProfile>,
) -> Result<ProbeResult> {
    let mut c = Client::new(host, community, Version::V2c, timeout)?;
    status_from_response_for(&c.get(&probe_oids())?, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a Response-PDU message with the given varbinds.
    pub(super) fn response(id: i64, varbinds: &[(Vec<u32>, Vec<u8>)]) -> Vec<u8> {
        let mut list = Vec::new();
        for (oid, value_tlv) in varbinds {
            let mut vb = encode_oid(oid);
            vb.extend_from_slice(value_tlv);
            list.extend(tlv(TAG_SEQUENCE, &vb));
        }
        let mut body = encode_int(id);
        body.extend(encode_int(0));
        body.extend(encode_int(0));
        body.extend(tlv(TAG_SEQUENCE, &list));
        let mut msg = encode_int(1);
        msg.extend(tlv(TAG_OCTET_STRING, b"public"));
        msg.extend(tlv(PDU_RESPONSE, &body));
        tlv(TAG_SEQUENCE, &msg)
    }

    fn status_reply(device: i64, printer: i64, errors: &[u8], media: &[u8]) -> Vec<u8> {
        let o = status_oids();
        response(
            7,
            &[
                (o[0].clone(), encode_int(device)),
                (o[1].clone(), encode_int(printer)),
                (o[2].clone(), tlv(TAG_OCTET_STRING, errors)),
                (o[3].clone(), tlv(TAG_OCTET_STRING, media)),
            ],
        )
    }

    #[test]
    fn oid_round_trip() {
        for s in ["1.3.6.1.4.1.2435.2.3.9.1.1.7.0", "2.999.4294967295", "0.39"] {
            let o = parse_oid(s).unwrap();
            let enc = encode_oid(&o);
            let (_, c, _) = read_tlv(&enc).unwrap();
            assert_eq!(decode_oid(c).unwrap(), o, "{s}");
        }
        assert!(parse_oid("1.40").is_err());
        assert!(parse_oid("1").is_err());
        assert!(parse_oid("1.x").is_err());
    }

    #[test]
    fn integers() {
        for v in [
            0i64,
            1,
            127,
            128,
            255,
            256,
            -1,
            -128,
            -129,
            0x5101,
            i64::MAX,
            i64::MIN,
        ] {
            let enc = encode_int(v);
            let (_, c, _) = read_tlv(&enc).unwrap();
            assert_eq!(decode_int(c).unwrap(), v);
        }
        assert_eq!(encode_int(128), [0x02, 0x02, 0x00, 0x80]);
        assert!(decode_int(&[]).is_err());
        assert!(decode_int(&[1; 9]).is_err());
    }

    #[test]
    fn decodes_status() {
        let r = decode_response(&status_reply(2, 3, &[0x00], b"9mm(0.35\")")).unwrap();
        let st = status_from_response(&r).unwrap();
        assert_eq!(st.state, PrinterState::Idle);
        assert!(st.reasons.is_empty());
        assert_eq!(st.loaded_width_mm, Some(9.0));
        assert_eq!(st.media_name.as_deref(), Some("9mm(0.35\")"));

        // doorOpen (bit 4) and lowPaper (bit 0).
        let r = decode_response(&status_reply(3, 1, &[0x88], b"")).unwrap();
        let st = status_from_response(&r).unwrap();
        assert_eq!(st.state, PrinterState::Stopped);
        assert_eq!(st.reasons, ["media-low", "door-open"]);
        assert_eq!(st.loaded_width_mm, None);

        let r = decode_response(&status_reply(2, 4, &[0x00, 0x04], b"12mm")).unwrap();
        let st = status_from_response(&r).unwrap();
        assert_eq!(st.state, PrinterState::Stopped);
        assert_eq!(st.reasons, ["input-tray-empty"]);
    }

    #[test]
    fn fallback_reads_status_block() {
        let o = probe_oids();
        // HSe-241 block (plan.md "Cassette detection over SNMP").
        let mut block = vec![
            0x80, 0x20, 0x42, 0x30, 0x68, 0x30, 0x04, 0, 0, 0, 0x12, 0x11,
        ];
        block.resize(32, 0);
        block[15] = 0x40;
        block[24] = 0x70;
        block[25] = 0x08;
        let varbinds = |block: &[u8]| {
            vec![
                (o[0].clone(), encode_int(2)),
                (o[1].clone(), encode_int(3)),
                (o[2].clone(), tlv(TAG_OCTET_STRING, &[0x00])),
                (o[3].clone(), tlv(TAG_OCTET_STRING, b"18mm(0.70\")")),
                (o[4].clone(), tlv(TAG_OCTET_STRING, block)),
            ]
        };
        let r = decode_response(&response(7, &varbinds(&block))).unwrap();
        let st = status_from_response(&r).unwrap();
        let tape = st.loaded_tape.unwrap();
        assert_eq!(tape.size, 17.7);
        assert_eq!(
            tape.material.r#type,
            stripsmith_model::MaterialType::HeatShrink
        );
        assert_eq!(st.loaded_width_mm, Some(17.7));

        // A malformed block leaves the rest of the probe intact.
        let r = decode_response(&response(7, &varbinds(&block[..20]))).unwrap();
        let st = status_from_response(&r).unwrap();
        assert_eq!((st.cassette, st.loaded_tape), (None, None));
        assert_eq!(st.loaded_width_mm, Some(18.0));
        assert_eq!(st.state, PrinterState::Idle);
    }

    #[test]
    fn every_truncation_fails_cleanly() {
        let full = status_reply(2, 3, &[0x00], b"9mm(0.35\")");
        for n in 0..full.len() {
            assert!(decode_response(&full[..n]).is_err(), "prefix {n}");
        }
    }

    #[test]
    fn rejects_malformed() {
        // Request PDU instead of response.
        let mut req = encode_request(Version::V2c, "public", PDU_GET, 1, &status_oids());
        assert!(decode_response(&req).is_err());
        // Huge declared length.
        req[1] = 0x84;
        assert!(decode_response(&req).is_err());
        // Over-long OID arc.
        let mut bad = vec![TAG_OID, 7, 0x2B];
        bad.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F]);
        let (_, c, _) = read_tlv(&bad).unwrap();
        assert!(decode_oid(c).is_err());
        // Truncated OID.
        assert!(decode_oid(&[0x2B, 0x86]).is_err());
        // Garbage.
        assert!(decode_response(&[0xFF; 40]).is_err());
        assert!(decode_response(&[]).is_err());
    }
}
