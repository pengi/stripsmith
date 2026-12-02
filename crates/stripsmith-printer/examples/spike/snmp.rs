//! Hand-rolled SNMPv1/v2c GET and GETNEXT (RFC 1157, RFC 3416) for probing
//! the printer's MIB-II, Host Resources MIB (RFC 2790) and Printer MIB
//! (RFC 3805) objects.

use std::net::UdpSocket;
use std::time::Duration;

use crate::{SpikeError, hex};

const SNMP_PORT: u16 = 161;
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const ATTEMPTS: u32 = 2;

const TAG_INTEGER: u8 = 0x02;
const TAG_OCTET_STRING: u8 = 0x04;
const TAG_NULL: u8 = 0x05;
const TAG_OID: u8 = 0x06;
const TAG_SEQUENCE: u8 = 0x30;
const PDU_GET: u8 = 0xA0;
const PDU_GET_NEXT: u8 = 0xA1;
const PDU_RESPONSE: u8 = 0xA2;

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

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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

pub fn oid_str(o: &[u32]) -> String {
    o.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

pub fn parse_oid(s: &str) -> Vec<u32> {
    s.trim_start_matches('.')
        .split('.')
        .map(|a| a.parse().expect("static OID"))
        .collect()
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

fn encode_oid(arcs: &[u32]) -> Vec<u8> {
    let mut content = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &arc in &arcs[2..] {
        let mut groups = vec![(arc & 0x7F) as u8];
        let mut v = arc >> 7;
        while v > 0 {
            groups.push(0x80 | (v & 0x7F) as u8);
            v >>= 7;
        }
        content.extend(groups.iter().rev());
    }
    tlv(TAG_OID, &content)
}

/// Encodes a GET or GETNEXT message for `oids`.
fn encode_request(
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

fn ber_err(what: &str) -> SpikeError {
    SpikeError::Protocol(format!("[snmp error]: Invalid BER encoding: {what}"))
}

/// Splits one TLV off the front of `buf`.
fn read_tlv(buf: &[u8]) -> Result<(u8, &[u8], &[u8]), SpikeError> {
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

fn decode_int(c: &[u8]) -> i64 {
    let mut v: i64 = if c.first().is_some_and(|&b| b & 0x80 != 0) {
        -1
    } else {
        0
    };
    for &b in c {
        v = (v << 8) | i64::from(b);
    }
    v
}

fn decode_uint(c: &[u8]) -> u64 {
    c.iter().fold(0u64, |a, &b| (a << 8) | u64::from(b))
}

fn decode_oid(c: &[u8]) -> Vec<u32> {
    let mut arcs = Vec::new();
    if let Some(&first) = c.first() {
        arcs.push(u32::from(first) / 40);
        arcs.push(u32::from(first) % 40);
    }
    let mut v = 0u32;
    for &b in c.iter().skip(1) {
        v = (v << 7) | u32::from(b & 0x7F);
        if b & 0x80 == 0 {
            arcs.push(v);
            v = 0;
        }
    }
    arcs
}

fn decode_value(tag: u8, c: &[u8]) -> Value {
    match tag {
        TAG_INTEGER => Value::Integer(decode_int(c)),
        TAG_OCTET_STRING => Value::OctetString(c.to_vec()),
        TAG_NULL => Value::Null,
        TAG_OID => Value::Oid(decode_oid(c)),
        // RFC 3416 section 3: application-wide types.
        0x40 => Value::IpAddress(c.to_vec()),
        0x41 => Value::Counter32(decode_uint(c)),
        0x42 => Value::Gauge32(decode_uint(c)),
        0x43 => Value::TimeTicks(decode_uint(c)),
        0x46 => Value::Counter64(decode_uint(c)),
        // RFC 3416 section 3: exceptions in Response-PDU varbinds.
        0x80 => Value::NoSuchObject,
        0x81 => Value::NoSuchInstance,
        0x82 => Value::EndOfMibView,
        other => Value::Other(other, c.to_vec()),
    }
}

/// One OID with its value.
pub type VarBind = (Vec<u32>, Value);

pub struct Response {
    pub request_id: i64,
    pub error_status: i64,
    pub error_index: i64,
    pub varbinds: Vec<VarBind>,
}

fn decode_response(buf: &[u8]) -> Result<Response, SpikeError> {
    let (tag, msg, _) = read_tlv(buf)?;
    if tag != TAG_SEQUENCE {
        return Err(ber_err("message is not a SEQUENCE"));
    }
    let (_, _version, rest) = read_tlv(msg)?;
    let (_, _community, rest) = read_tlv(rest)?;
    let (pdu, body, _) = read_tlv(rest)?;
    if pdu != PDU_RESPONSE {
        return Err(SpikeError::Protocol(format!(
            "[snmp error]: Unexpected PDU type {pdu:02X}h"
        )));
    }
    let (_, rid, rest) = read_tlv(body)?;
    let (_, es, rest) = read_tlv(rest)?;
    let (_, ei, rest) = read_tlv(rest)?;
    let (_, mut list, _) = read_tlv(rest)?;
    let mut varbinds = Vec::new();
    while !list.is_empty() {
        let (_, vb, next) = read_tlv(list)?;
        list = next;
        let (_, name, rest) = read_tlv(vb)?;
        let (vtag, value, _) = read_tlv(rest)?;
        varbinds.push((decode_oid(name), decode_value(vtag, value)));
    }
    Ok(Response {
        request_id: decode_int(rid),
        error_status: decode_int(es),
        error_index: decode_int(ei),
        varbinds,
    })
}

/// UDP SNMP client bound to one agent.
pub struct Client {
    socket: UdpSocket,
    pub version: Version,
    community: String,
    next_id: i64,
}

impl Client {
    pub fn new(host: &str, community: &str, version: Version) -> Result<Self, SpikeError> {
        let addr = crate::net::resolve(host, SNMP_PORT)?;
        let bind = if addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let socket =
            UdpSocket::bind(bind).map_err(|e| SpikeError::io("Cannot bind UDP socket", e))?;
        socket
            .connect(addr)
            .map_err(|e| SpikeError::io(format!("Cannot connect UDP socket to {addr}"), e))?;
        socket
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|e| SpikeError::io("Cannot set read timeout", e))?;
        Ok(Self {
            socket,
            version,
            community: community.to_owned(),
            next_id: 0x5100,
        })
    }

    fn request(&mut self, pdu: u8, oids: &[Vec<u32>]) -> Result<Response, SpikeError> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = encode_request(self.version, &self.community, pdu, id, oids);
        let mut buf = vec![0u8; 65535];
        let mut last_err = None;
        for _ in 0..ATTEMPTS {
            self.socket
                .send(&msg)
                .map_err(|e| SpikeError::io("Cannot send SNMP request", e))?;
            loop {
                match self.socket.recv(&mut buf) {
                    Ok(n) => {
                        let resp = decode_response(&buf[..n])?;
                        if resp.request_id == id {
                            return Ok(resp);
                        }
                        // Stale reply to an earlier attempt; keep waiting.
                    }
                    Err(e) => {
                        last_err = Some(e);
                        break;
                    }
                }
            }
        }
        Err(SpikeError::io(
            format!(
                "Cannot get SNMP reply ({:?}, {ATTEMPTS} attempts)",
                self.version
            ),
            last_err.expect("at least one attempt"),
        ))
    }

    pub fn get(&mut self, oid: &[u32]) -> Result<Response, SpikeError> {
        self.request(PDU_GET, &[oid.to_vec()])
    }

    pub fn get_next(&mut self, oid: &[u32]) -> Result<Response, SpikeError> {
        self.request(PDU_GET_NEXT, &[oid.to_vec()])
    }

    /// Walks `prefix` with GETNEXT, returning at most `limit` varbinds and
    /// whether the subtree ended before the limit.
    pub fn walk(
        &mut self,
        prefix: &[u32],
        limit: usize,
    ) -> Result<(Vec<VarBind>, bool), SpikeError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oid_round_trip() {
        let o = parse_oid("1.3.6.1.4.1.2435.2.3.9.1.1.7.0");
        let enc = encode_oid(&o);
        let (_, c, _) = read_tlv(&enc).unwrap();
        assert_eq!(decode_oid(c), o);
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
            i64::from(i32::MAX),
        ] {
            let enc = encode_int(v);
            let (_, c, _) = read_tlv(&enc).unwrap();
            assert_eq!(decode_int(c), v);
        }
        assert_eq!(encode_int(128), [0x02, 0x02, 0x00, 0x80]);
    }

    #[test]
    fn decodes_response() {
        let mut vb = encode_oid(&parse_oid("1.3.6.1.2.1.1.1.0"));
        vb.extend(tlv(TAG_OCTET_STRING, b"Brother"));
        let mut body = encode_int(7);
        body.extend(encode_int(0));
        body.extend(encode_int(0));
        body.extend(tlv(TAG_SEQUENCE, &tlv(TAG_SEQUENCE, &vb)));
        let mut msg = encode_int(1);
        msg.extend(tlv(TAG_OCTET_STRING, b"public"));
        msg.extend(tlv(PDU_RESPONSE, &body));
        let r = decode_response(&tlv(TAG_SEQUENCE, &msg)).unwrap();
        assert_eq!(r.request_id, 7);
        assert_eq!(r.varbinds[0].1, Value::OctetString(b"Brother".to_vec()));
    }
}
