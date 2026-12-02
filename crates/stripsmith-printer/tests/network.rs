//! Probes against a real printer; never sends print data.
//!
//! Run with `STRIPSMITH_TEST_PRINTER=<host> cargo test -p stripsmith-printer
//! --test network -- --ignored`. With `STRIPSMITH_CAPTURE_DIR=<dir>` the raw
//! IPP and SNMP replies are written there for use as fixtures.

use std::path::PathBuf;
use std::time::Duration;

use stripsmith_printer::probe::{ipp, snmp};
use stripsmith_printer::{NetworkProbe, Probe, ProbeSource};

fn host() -> String {
    std::env::var("STRIPSMITH_TEST_PRINTER")
        .expect("[test error]: Missing environment variable STRIPSMITH_TEST_PRINTER")
}

fn capture(name: &str, bytes: &[u8]) {
    if let Ok(dir) = std::env::var("STRIPSMITH_CAPTURE_DIR") {
        let path = PathBuf::from(dir).join(name);
        std::fs::write(&path, bytes).unwrap();
        eprintln!("wrote {}", path.display());
    }
}

#[test]
#[ignore = "needs a printer in STRIPSMITH_TEST_PRINTER"]
fn ipp_probe() {
    let client = ipp::IppClient::new(&host());
    let raw = client.fetch_raw(&ipp::STATUS_ATTRIBUTES).unwrap();
    capture("ipp_status.bin", &raw);
    let status = ipp::status_from_response(&ipp::decode_response(&raw).unwrap()).unwrap();
    eprintln!("{status:?}");
    assert_eq!(status.source, ProbeSource::Ipp);
    assert!(status.loaded_width_mm.is_some());
}

#[test]
#[ignore = "needs a printer in STRIPSMITH_TEST_PRINTER"]
fn snmp_probe() {
    let mut c = snmp::Client::new(
        &host(),
        "public",
        snmp::Version::V2c,
        Duration::from_secs(3),
    )
    .unwrap();
    let raw = c.request_raw(snmp::PDU_GET, &snmp::status_oids()).unwrap();
    capture("snmp_status.bin", &raw);
    let status = snmp::status_from_response(&snmp::decode_response(&raw).unwrap()).unwrap();
    eprintln!("{status:?}");
    assert_eq!(status.source, ProbeSource::Snmp);
    assert!(status.loaded_width_mm.is_some());
}

#[test]
#[ignore = "needs a printer in STRIPSMITH_TEST_PRINTER"]
fn network_probe() {
    let status = NetworkProbe::new(&host()).probe().unwrap();
    eprintln!("{status:?}");
    assert_eq!(status.source, ProbeSource::Ipp);
}
