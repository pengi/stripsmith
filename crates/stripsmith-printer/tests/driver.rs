//! Driver behaviour with an in-memory transport and a scripted probe.

use std::time::Duration;

use stripsmith_model::{Bitmap, Color, MaterialType, pt_p750w};
use stripsmith_printer::{
    BrotherPt, Completion, CompletionPolicy, Error, FakeProbe, JobOptions, Label, MemoryTransport,
    Printer, PrinterState, PrinterUri, ProbeResult, ProbeSource, TcpConnector, TcpOptions,
};

fn status(state: PrinterState, width: Option<f64>, reasons: &[&str]) -> ProbeResult {
    ProbeResult {
        state,
        reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
        loaded_width_mm: width,
        media_name: width.map(|w| format!("roll_current_{w}x0mm")),
        source: ProbeSource::Ipp,
        cassette: None,
        loaded_tape: None,
        make_and_model: None,
    }
}

fn idle(width: f64) -> ProbeResult {
    status(PrinterState::Idle, Some(width), &[])
}

fn busy(width: f64) -> ProbeResult {
    status(PrinterState::Processing, Some(width), &[])
}

fn fast_policy() -> CompletionPolicy {
    CompletionPolicy {
        poll_interval: Duration::from_millis(1),
        min_timeout: Duration::from_millis(200),
        mm_per_sec: 1e6,
        idle_grace: Duration::from_millis(30),
    }
}

fn printer(script: Vec<Result<ProbeResult, String>>) -> (BrotherPt, MemoryTransport) {
    let mem = MemoryTransport::new();
    let mut p = BrotherPt::with_parts(
        Box::new(mem.clone()),
        pt_p750w(),
        Some(Box::new(FakeProbe::new(script))),
    );
    p.set_completion_policy(fast_policy());
    (p, mem)
}

fn label_9mm() -> Bitmap {
    let mut b = Bitmap::new(128, 100);
    for l in 14..86 {
        b.set(l, 60, true);
    }
    b
}

#[test]
fn width_mismatch_refuses_without_sending() {
    let (mut p, mem) = printer(vec![Ok(idle(9.0))]);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(12.0))
        .unwrap_err();
    // The 9 mm raster fits 12 mm pins too; the probe refuses, not the encoder.
    assert_eq!(
        e.to_string(),
        "[tape mismatch]: Expected 12 mm tape, loaded 9 mm"
    );
    assert!(matches!(
        e,
        Error::TapeMismatch {
            expected: 12.0,
            loaded: 9.0
        }
    ));
    assert_eq!(mem.connections(), 0);
    assert!(mem.sent().is_empty());
}

#[test]
fn family_mismatch_refuses_without_sending() {
    // HS 3:1 9.0 mm loaded; a 9 mm flat tape job has the same width but
    // another pin range.
    let mut st = idle(9.0);
    st.loaded_tape = Some(stripsmith_model::Cassette {
        size: 9.0,
        material: stripsmith_model::Material {
            r#type: MaterialType::HeatShrink3To1,
            color: Color::White,
            text_color: Color::Black,
        },
    });
    let (mut p, mem) = printer(vec![Ok(st)]);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "[tape mismatch]: Expected flat tape, loaded heat-shrink tube 3:1"
    );
    assert_eq!(mem.connections(), 0);
}

#[test]
fn stopped_printer_refuses() {
    let (mut p, mem) = printer(vec![Ok(status(
        PrinterState::Stopped,
        Some(9.0),
        &["cover-open"],
    ))]);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "[printer error]: Printer stopped: cover open"
    );
    assert!(mem.sent().is_empty());
    let e = p.finish(&JobOptions::new(9.0)).unwrap_err();
    assert!(matches!(e, Error::Stopped { .. }));
    assert_eq!(mem.connections(), 0);
}

#[test]
fn blocking_reason_while_idle_refuses() {
    let (mut p, mem) = printer(vec![Ok(status(
        PrinterState::Idle,
        None,
        &["media-empty", "media-low-warning"],
    ))]);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "[printer error]: Printer stopped: media empty"
    );
    assert!(mem.sent().is_empty());
}

#[test]
fn probe_failure_refuses() {
    let (mut p, mem) = printer(vec![Err("Cannot read printer status".into())]);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap_err();
    assert_eq!(e.to_string(), "[probe error]: Cannot read printer status");
    assert!(mem.sent().is_empty());
}

#[test]
fn invalid_job_fails_before_probe() {
    let (mut p, mem) = printer(vec![Ok(idle(9.0))]);
    let e = p.print(&[], &JobOptions::new(9.0)).unwrap_err();
    assert_eq!(e.to_string(), "[job error]: Missing labels: job has none");
    assert_eq!(mem.connections(), 0);
}

#[test]
fn completion_confirmed() {
    let (mut p, mem) = printer(vec![
        Ok(idle(9.0)),
        Ok(busy(9.0)),
        Ok(busy(9.0)),
        Ok(idle(9.0)),
    ]);
    let b = label_9mm();
    let r = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap();
    assert_eq!(r.completion, Completion::Confirmed);
    assert_eq!(r.pages, 1);
    assert_eq!(r.bytes_sent, mem.sent().len());
    assert_eq!(mem.connections(), 1);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn completion_unconfirmed_when_never_processing() {
    let (mut p, mem) = printer(vec![Ok(idle(9.0))]);
    let b = label_9mm();
    let r = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap();
    assert_eq!(r.completion, Completion::Unconfirmed);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    assert!(!mem.sent().is_empty());
}

#[test]
fn completion_unconfirmed_when_stuck_processing() {
    let (mut p, _) = printer(vec![Ok(idle(9.0)), Ok(busy(9.0))]);
    let b = label_9mm();
    let r = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap();
    assert_eq!(r.completion, Completion::Unconfirmed);
    assert_eq!(r.warnings, ["Printer still processing after 0.2 s"]);
}

#[test]
fn completion_unconfirmed_when_probe_fails() {
    let (mut p, _) = printer(vec![Ok(idle(9.0)), Err("gone".into())]);
    let r = p.finish(&JobOptions::new(9.0)).unwrap();
    assert_eq!(r.completion, Completion::Unconfirmed);
    assert_eq!(
        r.warnings,
        ["Cannot confirm completion: [probe error]: gone"]
    );
}

#[test]
fn cover_open_during_job_is_error() {
    let (mut p, mem) = printer(vec![
        Ok(idle(9.0)),
        Ok(busy(9.0)),
        Ok(status(PrinterState::Stopped, Some(9.0), &["cover-open"])),
    ]);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "[printer error]: Printer stopped during job: cover open"
    );
    assert!(!mem.sent().is_empty(), "job was sent before the error");
}

#[test]
fn unknown_width_and_warnings_are_reported() {
    let (mut p, _) = printer(vec![
        Ok(status(PrinterState::Idle, None, &["media-low-warning"])),
        Ok(busy(9.0)),
        Ok(idle(9.0)),
    ]);
    let b = label_9mm();
    let r = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap();
    assert_eq!(
        r.warnings,
        [
            "Printer reports media low warning",
            "Loaded tape width unknown, not checked"
        ]
    );
}

#[test]
fn no_probe_is_unconfirmed() {
    let mem = MemoryTransport::new();
    let mut p = BrotherPt::with_parts(Box::new(mem.clone()), pt_p750w(), None);
    assert!(p.probe().unwrap().is_none());
    let b = label_9mm();
    let r = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap();
    assert_eq!(r.completion, Completion::Unconfirmed);
    assert_eq!(p.describe(), "memory");
}

#[test]
fn one_connection_per_job() {
    let (mut p, mem) = printer(vec![Ok(idle(9.0))]);
    let b = label_9mm();
    let opts = JobOptions {
        chain: true,
        ..JobOptions::new(9.0)
    };
    let first = p.print(&[Label::new(&b, 180)], &opts).unwrap();
    p.print(&[Label::new(&b, 180)], &opts).unwrap();
    p.finish(&opts).unwrap();
    assert_eq!(mem.connections(), 3);
    // Every job starts with invalidate + initialize.
    let sent = mem.sent();
    assert_eq!(
        &sent[..102],
        &sent[first.bytes_sent..first.bytes_sent + 102]
    );
}

#[test]
fn file_uri_dumps_session() {
    let dir = std::env::temp_dir().join(format!("stripsmith-drv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.bin");
    let _ = std::fs::remove_file(&path);
    let uri = PrinterUri::File { path: path.clone() };
    let mut p = BrotherPt::new(&uri, pt_p750w());
    assert!(p.probe().unwrap().is_none());
    let b = label_9mm();
    let r1 = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap();
    let r2 = p.finish(&JobOptions::new(9.0)).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().len() as usize,
        r1.bytes_sent + r2.bytes_sent
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn connect_timeout_message() {
    // TEST-NET-1 (RFC 5737) is not routed: the connect either times out
    // (the sleeping-printer case) or fails at once on hosts without a
    // default route.
    let connector = TcpConnector {
        host: "192.0.2.1".into(),
        port: 9100,
        options: TcpOptions {
            connect_timeout: Duration::from_millis(200),
            write_timeout: Duration::from_secs(5),
        },
    };
    let mut p = BrotherPt::with_parts(Box::new(connector), pt_p750w(), None);
    let b = label_9mm();
    let e = p
        .print(&[Label::new(&b, 180)], &JobOptions::new(9.0))
        .unwrap_err();
    match e {
        Error::Unreachable { .. } => assert_eq!(
            e.to_string(),
            "[printer error]: Cannot reach printer at 192.0.2.1: no answer within 0.2 s (asleep or off)"
        ),
        Error::Connect { .. } => {}
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn closed_port_message() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let connector = TcpConnector {
        host: "127.0.0.1".into(),
        port,
        options: TcpOptions::default(),
    };
    let mut p = BrotherPt::with_parts(Box::new(connector), pt_p750w(), None);
    let e = p.finish(&JobOptions::new(9.0)).unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[printer error]: Cannot connect to printer at 127.0.0.1: "),
        "{e}"
    );
}
