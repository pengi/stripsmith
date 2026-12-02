//! IPP and SNMP parsers against replies recorded from a PT-P750W (9 mm tape
//! loaded, idle), and against damaged copies of them.

use stripsmith_printer::probe::{ipp, snmp};
use stripsmith_printer::{PrinterState, ProbeSource};

const IPP_REPLY: &[u8] = include_bytes!("fixtures/ipp_status.bin");
const SNMP_REPLY: &[u8] = include_bytes!("fixtures/snmp_status.bin");

#[test]
fn ipp_recorded_reply() {
    let resp = ipp::decode_response(IPP_REPLY).unwrap();
    assert_eq!(resp.version, (1, 1));
    // successful-ok-ignored-or-substituted-attributes: the printer lacks
    // printer-state-message (RFC 8011 section B.1.2.2).
    assert_eq!(resp.status_code, 1);
    let st = ipp::status_from_response(&resp).unwrap();
    assert_eq!(st.state, PrinterState::Idle);
    assert!(st.reasons.is_empty());
    assert_eq!(st.loaded_width_mm, Some(9.0));
    assert_eq!(st.media_name.as_deref(), Some("roll_current_9x0mm"));
    assert_eq!(st.source, ProbeSource::Ipp);
    let col = resp.first("media-col-ready").unwrap().to_string();
    assert!(col.contains("media-size={x-dimension=900 "), "{col}");
}

#[test]
fn snmp_recorded_reply() {
    let resp = snmp::decode_response(SNMP_REPLY).unwrap();
    let st = snmp::status_from_response(&resp).unwrap();
    assert_eq!(st.state, PrinterState::Idle);
    assert!(st.reasons.is_empty());
    assert_eq!(st.loaded_width_mm, Some(9.0));
    assert_eq!(st.media_name.as_deref(), Some("9mm(0.35\")"));
    assert_eq!(st.source, ProbeSource::Snmp);
}

#[test]
fn truncated_replies_fail_cleanly() {
    for n in 0..IPP_REPLY.len() {
        assert!(
            ipp::decode_response(&IPP_REPLY[..n]).is_err(),
            "ipp prefix {n}"
        );
    }
    for n in 0..SNMP_REPLY.len() {
        assert!(
            snmp::decode_response(&SNMP_REPLY[..n]).is_err(),
            "snmp prefix {n}"
        );
    }
}

/// Flips every byte of the replies in turn; the decoders may accept or
/// reject the result but must not panic or loop.
#[test]
fn corrupted_replies_do_not_panic() {
    for (i, mask) in (0..IPP_REPLY.len()).flat_map(|i| [(i, 0xFF), (i, 0x80), (i, 0x01)]) {
        let mut b = IPP_REPLY.to_vec();
        b[i] ^= mask;
        if let Ok(r) = ipp::decode_response(&b) {
            let _ = ipp::status_from_response(&r);
        }
    }
    for (i, mask) in (0..SNMP_REPLY.len()).flat_map(|i| [(i, 0xFF), (i, 0x80), (i, 0x01)]) {
        let mut b = SNMP_REPLY.to_vec();
        b[i] ^= mask;
        if let Ok(r) = snmp::decode_response(&b) {
            let _ = snmp::status_from_response(&r);
        }
    }
}

#[test]
fn oversized_ipp_body_is_rejected() {
    let mut b = IPP_REPLY.to_vec();
    b.resize(ipp::MAX_BODY + 1, 0);
    let e = ipp::decode_response(&b).unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[probe error]: Invalid IPP response: "),
        "{e}"
    );
}
