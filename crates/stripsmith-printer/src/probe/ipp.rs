//! IPP status probe of Brother printers: Get-Printer-Attributes for state,
//! reasons and the loaded media (RFC 8011 section 4.2.5), over the shared
//! client in [`crate::ipp`].

use std::time::Duration;

use super::{PrinterState, ProbeResult, ProbeSource, width_from_media_name};
use crate::error::{Error, Result};
use crate::ipp::Endpoint;

pub use crate::ipp::{Attribute, IPP_PORT, IppValue, MAX_BODY, Member, Message as Response};

/// Printer resource of Brother network printers; `/ipp` answers the same.
pub const DEFAULT_PATH: &str = "/ipp/print";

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

/// Encodes a Get-Printer-Attributes request (RFC 8011 section 4.2.5.1).
pub fn encode_request(printer_uri: &str, requested: &[&str]) -> Vec<u8> {
    let mut m =
        crate::ipp::Message::request(crate::ipp::op::GET_PRINTER_ATTRIBUTES, 1, Some(printer_uri));
    m.group_mut(crate::ipp::group::OPERATION).push(
        "requested-attributes",
        requested
            .iter()
            .map(|k| IppValue::Keyword((*k).to_owned()))
            .collect(),
    );
    m.encode()
}

/// Decodes an IPP response body.
pub fn decode_response(buf: &[u8]) -> Result<Response> {
    crate::ipp::decode(buf)
}

/// Turns a Get-Printer-Attributes response into a probe result.
pub fn status_from_response(resp: &Response) -> Result<ProbeResult> {
    // RFC 8011 section 4.1.6: 0x0000-0x00FF are successful status codes.
    if resp.code > 0x00FF {
        return Err(Error::Probe(format!(
            "Unexpected IPP status-code {:#06x}",
            resp.code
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

    fn endpoint(&self) -> Endpoint {
        Endpoint::new(&self.host, self.port, &self.path)
    }

    /// Returns the `ipp://` URI of the printer resource.
    pub fn printer_uri(&self) -> String {
        self.endpoint().printer_uri()
    }

    /// Sends Get-Printer-Attributes and returns the raw IPP body.
    pub fn fetch_raw(&self, requested: &[&str]) -> Result<Vec<u8>> {
        let body = encode_request(&self.printer_uri(), requested);
        self.endpoint().exchange_raw(&body, &[], self.timeout)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipp::tag::{
        BEG_COLLECTION as TAG_BEG_COLLECTION, CHARSET as TAG_CHARSET,
        END_COLLECTION as TAG_END_COLLECTION, ENUM as TAG_ENUM, INTEGER as TAG_INTEGER,
        KEYWORD as TAG_KEYWORD, MEMBER_NAME as TAG_MEMBER_NAME,
    };
    const TAG_END: u8 = crate::ipp::group::END;

    fn push_attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
        out.push(tag);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value);
    }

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
    fn error_status_code() {
        let mut r = response(&[]);
        r[2] = 0x04;
        let resp = decode_response(&r).unwrap();
        assert_eq!(
            status_from_response(&resp).unwrap_err().to_string(),
            "[probe error]: Unexpected IPP status-code 0x0400"
        );
    }
}
