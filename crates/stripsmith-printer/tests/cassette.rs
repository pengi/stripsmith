//! Status blocks read over SNMP from a PT-P750W with three cassettes
//! (plan.md "Cassette detection over SNMP"), and damaged blocks.

use stripsmith_model::{Color, MediaKind, TapeSpec};
use stripsmith_printer::brother::status::{MediaType, Status};
use stripsmith_printer::probe::snmp::{self, Response, Value};
use stripsmith_printer::{PrinterState, ProbeResult, ProbeSource};

const TZE_241: [u8; 32] = [
    0x80, 0x20, 0x42, 0x30, 0x68, 0x30, 0x04, 0x00, 0x00, 0x00, 0x12, 0x01, 0x00, 0x00, 0x00, 0x40,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const HSE_241: [u8; 32] = [
    0x80, 0x20, 0x42, 0x30, 0x68, 0x30, 0x04, 0x00, 0x00, 0x00, 0x12, 0x11, 0x00, 0x00, 0x00, 0x40,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x70, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const TZE_621: [u8; 32] = [
    0x80, 0x20, 0x42, 0x30, 0x68, 0x30, 0x04, 0x00, 0x00, 0x00, 0x09, 0x01, 0x00, 0x00, 0x00, 0x40,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

fn idle_ipp(media_name: Option<&str>, width: Option<f64>) -> ProbeResult {
    let mut r = ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
    r.media_name = media_name.map(str::to_owned);
    r.loaded_width_mm = width;
    r
}

fn block_response(value: Value) -> Response {
    Response {
        request_id: 1,
        error_status: 0,
        error_index: 0,
        varbinds: vec![(snmp::parse_oid(snmp::BROTHER_STATUS_BLOCK).unwrap(), value)],
    }
}

fn tube(width_mm: f64) -> TapeSpec {
    TapeSpec {
        width_mm,
        media: MediaKind::HeatShrink,
        tape_color: Color::White,
        text_color: Color::Black,
    }
}

#[test]
fn tze_241() {
    let s = Status::decode(&TZE_241).unwrap();
    assert!(s.errors().is_empty());
    let r = idle_ipp(Some("roll_current_18x0mm"), Some(18.0)).with_cassette(Some(s));
    assert_eq!(
        r.loaded_tape,
        Some(TapeSpec::laminated(18.0, Color::White, Color::Black))
    );
    assert_eq!(r.loaded_width_mm, Some(18.0));
    assert_eq!(
        r.cassette.unwrap().summary(),
        "PT-P750W (68h), width code 18, Laminated tape (01h), White (01h) tape, \
         Black (08h) text, errors: none"
    );
}

#[test]
fn tze_621() {
    let s = Status::decode(&TZE_621).unwrap();
    let r = idle_ipp(Some("roll_current_9x0mm"), Some(9.0)).with_cassette(Some(s));
    assert_eq!(
        r.loaded_tape,
        Some(TapeSpec::laminated(9.0, Color::Yellow, Color::Black))
    );
}

#[test]
fn hse_241_width_from_ipp_or_code() {
    let s = Status::decode(&HSE_241).unwrap();
    assert_eq!(s.media_type, MediaType::HeatShrink2to1);
    assert_eq!(s.media_width_mm, 18);
    // IPP gives the exact width.
    let r = idle_ipp(Some("roll_current_17.7x0mm"), Some(17.7)).with_cassette(Some(s.clone()));
    assert_eq!(r.loaded_tape, Some(tube(17.7)));
    // Status block alone: code 18 resolves to the nearest HS 2:1 tube.
    let r = idle_ipp(None, None).with_cassette(Some(s.clone()));
    assert_eq!(r.loaded_tape, Some(tube(17.7)));
    assert_eq!(r.loaded_width_mm, Some(17.7));
    // SNMP fallback: the media name rounds to 18 mm; the tube wins.
    let mut snmp_like = ProbeResult::new(PrinterState::Idle, ProbeSource::Snmp);
    snmp_like.media_name = Some("18mm(0.70\")".to_owned());
    snmp_like.loaded_width_mm = Some(18.0);
    let r = snmp_like.with_cassette(Some(s));
    assert_eq!(r.loaded_tape, Some(tube(17.7)));
    assert_eq!(r.loaded_width_mm, Some(17.7));
}

#[test]
fn stopped_printer_hides_tape_but_keeps_block() {
    let s = Status::decode(&TZE_621).unwrap();
    let mut r = idle_ipp(Some("roll_current_24x0mm"), Some(24.0));
    r.state = PrinterState::Stopped;
    r.reasons = vec!["cover-open".to_owned()];
    let r = r.with_cassette(Some(s));
    assert_eq!(r.loaded_tape, None);
    assert_eq!(r.loaded_width_mm, None);
    assert!(r.cassette.is_some());

    let mut r = idle_ipp(None, None);
    r.reasons = vec!["media-empty".to_owned()];
    assert_eq!(
        r.with_cassette(Some(Status::decode(&TZE_241).unwrap()))
            .loaded_tape,
        None
    );
}

#[test]
fn block_from_snmp_response() {
    let st =
        snmp::status_block_from_response(&block_response(Value::OctetString(HSE_241.to_vec())))
            .unwrap()
            .unwrap();
    assert_eq!(st.media_type, MediaType::HeatShrink2to1);
    assert_eq!(
        snmp::status_block_from_response(&block_response(Value::NoSuchObject)).unwrap(),
        None
    );
}

#[test]
fn malformed_blocks() {
    let err = |v: Value| {
        snmp::status_block_from_response(&block_response(v))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        err(Value::OctetString(TZE_241[..31].to_vec())),
        "[probe error]: Invalid status block: [protocol error]: Invalid status length: expected 32 bytes, got 31"
    );
    let mut bad = TZE_241;
    bad[2] = b'X';
    assert!(err(Value::OctetString(bad.to_vec())).contains("Invalid status header"));
    assert_eq!(
        err(Value::Integer(5)),
        "[probe error]: Invalid status block: expected octet string, got INTEGER 5"
    );
    assert!(err(Value::OctetString(Vec::new())).contains("got 0"));

    // No media, incompatible tape and width code 0 give no tape.
    for (i, v) in [(11, 0x00), (11, 0xFF), (10, 0x00), (8, 0x01)] {
        let mut b = TZE_621;
        b[i] = v;
        let r = idle_ipp(None, None).with_cassette(Some(Status::decode(&b).unwrap()));
        assert_eq!(r.loaded_tape, None, "byte {i} = {v:02X}h");
    }
    // Unknown codes survive as `Other`.
    let mut b = TZE_621;
    b[24] = 0x77;
    b[11] = 0x05;
    let t = idle_ipp(None, None)
        .with_cassette(Some(Status::decode(&b).unwrap()))
        .loaded_tape
        .unwrap();
    assert_eq!(t.tape_color, Color::Other("tape colour 77h".into()));
    assert_eq!(t.media, MediaKind::Other("media type 05h".into()));
}
