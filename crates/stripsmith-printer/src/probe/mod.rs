//! Printer status over the network: IPP Get-Printer-Attributes first, SNMP
//! as fallback.
//!
//! The raw print port never answers on the PT-P750W (no `ESC i S` reply,
//! no status during printing; plan, "Tape detection"), so status, errors
//! and the loaded tape width come from these side channels. Neither reports
//! tape colour or media kind.

pub mod ipp;
pub mod snmp;

use std::collections::VecDeque;
use std::time::Duration;

use crate::error::{Error, Result};

/// Overall printer state, as IPP `printer-state` (RFC 8011 section 5.4.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrinterState {
    Idle,
    Processing,
    Stopped,
    Unknown,
}

/// Which protocol produced a [`ProbeResult`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeSource {
    Ipp,
    Snmp,
}

/// Printer status from one probe.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeResult {
    pub state: PrinterState,
    /// IPP `printer-state-reasons` keywords, without `none`. SNMP error
    /// bits are mapped to the same keywords.
    pub reasons: Vec<String>,
    /// Nominal width of the loaded tape.
    pub loaded_width_mm: Option<f64>,
    /// Printer's name for the loaded media, e.g. `roll_current_9x0mm`.
    pub media_name: Option<String>,
    pub source: ProbeSource,
}

impl ProbeResult {
    /// Returns a result in state `state` with nothing else known.
    pub fn new(state: PrinterState, source: ProbeSource) -> Self {
        Self {
            state,
            reasons: Vec::new(),
            loaded_width_mm: None,
            media_name: None,
            source,
        }
    }

    /// Clears `loaded_width_mm` when the printer is stopped or reports a
    /// blocking reason. With the cover open the PT-P750W reports a bogus
    /// `media-ready` of 24 mm over IPP although 9 mm tape is loaded; SNMP
    /// reports no tape. `media_name` stays for display.
    pub(crate) fn without_width_if_blocked(mut self) -> Self {
        if self.state == PrinterState::Stopped || !self.blocking_reasons().is_empty() {
            self.loaded_width_mm = None;
        }
        self
    }

    /// Returns the reasons that prevent printing.
    pub fn blocking_reasons(&self) -> Vec<String> {
        self.reasons
            .iter()
            .filter(|r| reason_blocks(r, self.state))
            .cloned()
            .collect()
    }

    /// Returns the reasons that only warn (`-warning` suffix, or a known
    /// non-blocking keyword while the printer is not stopped).
    pub fn warning_reasons(&self) -> Vec<String> {
        self.reasons
            .iter()
            .filter(|r| !r.ends_with("-report") && !reason_blocks(r, self.state))
            .cloned()
            .collect()
    }
}

/// Reasons that stop printing even without the `-error` suffix (RFC 8011
/// section 5.4.12 keywords; `offline` comes from the SNMP mapping).
const BLOCKING_REASONS: [&str; 12] = [
    "media-empty",
    "media-needed",
    "media-jam",
    "cover-open",
    "door-open",
    "interlock-open",
    "input-tray-missing",
    "output-area-full",
    "marker-supply-empty",
    "toner-empty",
    "shutdown",
    "offline",
];

/// Returns whether `reason` prevents printing. RFC 8011 section 5.4.12:
/// `-error` is an error, `-warning` and `-report` are not; without a suffix
/// a reason is an error when the printer is stopped.
pub fn reason_blocks(reason: &str, state: PrinterState) -> bool {
    if reason.ends_with("-warning") || reason.ends_with("-report") {
        return false;
    }
    if reason.ends_with("-error") {
        return true;
    }
    state == PrinterState::Stopped || BLOCKING_REASONS.contains(&reason)
}

/// Source of printer status.
pub trait Probe {
    fn probe(&mut self) -> Result<ProbeResult>;
}

/// Default timeout of each probe request.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Probe over the network: IPP on port 631, then SNMP v2c on port 161.
#[derive(Debug, Clone)]
pub struct NetworkProbe {
    pub ipp: ipp::IppClient,
    pub host: String,
    pub community: String,
    pub timeout: Duration,
}

impl NetworkProbe {
    /// Returns a probe for `host` with the default IPP path, community
    /// `public` and 5 s timeouts.
    pub fn new(host: &str) -> Self {
        Self {
            ipp: ipp::IppClient::new(host),
            host: host.to_owned(),
            community: "public".to_owned(),
            timeout: PROBE_TIMEOUT,
        }
    }
}

impl Probe for NetworkProbe {
    fn probe(&mut self) -> Result<ProbeResult> {
        let ipp_err = match self.ipp.probe() {
            Ok(r) => return Ok(r),
            Err(e) => e,
        };
        // A printer that does not even accept the IPP connection is asleep
        // or off; SNMP over UDP would only add another timeout.
        if matches!(ipp_err, Error::Unreachable { .. }) {
            return Err(ipp_err);
        }
        snmp::probe(&self.host, &self.community, self.timeout).map_err(|snmp_err| {
            Error::Probe(format!(
                "Cannot read printer status at {}: IPP: {}; SNMP: {}",
                self.host,
                strip_code(&ipp_err.to_string()),
                strip_code(&snmp_err.to_string())
            ))
        })
    }
}

/// Removes a leading `[error code]: ` for nesting one message in another.
fn strip_code(msg: &str) -> &str {
    match msg.strip_prefix('[').and_then(|m| m.split_once("]: ")) {
        Some((_, rest)) => rest,
        None => msg,
    }
}

/// Scripted probe for tests: returns the results in order and repeats the
/// last one once the script is used up. A `Err(message)` entry becomes
/// [`Error::Probe`].
#[derive(Debug, Clone)]
pub struct FakeProbe {
    script: VecDeque<Result<ProbeResult, String>>,
    last: Option<Result<ProbeResult, String>>,
    calls: usize,
}

impl FakeProbe {
    pub fn new(script: impl IntoIterator<Item = Result<ProbeResult, String>>) -> Self {
        Self {
            script: script.into_iter().collect(),
            last: None,
            calls: 0,
        }
    }

    /// Returns a probe that always reports `result`.
    pub fn always(result: ProbeResult) -> Self {
        Self::new([Ok(result)])
    }

    /// Returns how often [`Probe::probe`] was called.
    pub fn calls(&self) -> usize {
        self.calls
    }
}

impl Probe for FakeProbe {
    fn probe(&mut self) -> Result<ProbeResult> {
        self.calls += 1;
        if let Some(next) = self.script.pop_front() {
            self.last = Some(next);
        }
        match &self.last {
            Some(Ok(r)) => Ok(r.clone()),
            Some(Err(m)) => Err(Error::Probe(m.clone())),
            None => Err(Error::Probe("Missing scripted probe result".to_owned())),
        }
    }
}

/// Parses the leading tape width of a media name: `9mm(0.35")` (SNMP
/// prtInputMediaName), `roll_current_9x0mm` (IPP media-ready keyword,
/// PWG 5101.1 self-describing name: width x length in mm).
pub fn width_from_media_name(name: &str) -> Option<f64> {
    let dims = match name.strip_suffix("mm") {
        // PWG self-describing name: the last `_` part is `WxLmm`.
        Some(head) if name.contains('_') => head.rsplit('_').next()?.split('x').next()?,
        _ => {
            let end = name.find("mm")?;
            &name[..end]
        }
    };
    let w: f64 = dims.trim().parse().ok()?;
    (w.is_finite() && w > 0.0 && w < 1000.0).then_some(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_names() {
        assert_eq!(width_from_media_name("9mm(0.35\")"), Some(9.0));
        assert_eq!(width_from_media_name("3.5mm(0.13\")"), Some(3.5));
        assert_eq!(width_from_media_name("roll_current_9x0mm"), Some(9.0));
        assert_eq!(width_from_media_name("roll_current_3.5x0mm"), Some(3.5));
        assert_eq!(width_from_media_name("roll_24x0mm_24x0mm"), Some(24.0));
        for bad in [
            "",
            "mm",
            "none",
            "roll_current_x0mm",
            "-5mm",
            "nanmm",
            "1e9mm",
        ] {
            assert_eq!(width_from_media_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn reason_classes() {
        let mut r = ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
        r.reasons = vec![
            "cover-open".into(),
            "media-low-warning".into(),
            "other-report".into(),
            "toner-low".into(),
            "media-jam-error".into(),
        ];
        assert_eq!(r.blocking_reasons(), ["cover-open", "media-jam-error"]);
        assert_eq!(r.warning_reasons(), ["media-low-warning", "toner-low"]);
        r.state = PrinterState::Stopped;
        assert!(r.blocking_reasons().contains(&"toner-low".to_owned()));
    }

    #[test]
    fn fake_repeats_last() {
        let idle = ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
        let busy = ProbeResult::new(PrinterState::Processing, ProbeSource::Ipp);
        let mut f = FakeProbe::new([Ok(busy.clone()), Err("gone".into()), Ok(idle.clone())]);
        assert_eq!(f.probe().unwrap(), busy);
        assert_eq!(f.probe().unwrap_err().to_string(), "[probe error]: gone");
        assert_eq!(f.probe().unwrap(), idle);
        assert_eq!(f.probe().unwrap(), idle);
        assert_eq!(f.calls(), 4);
    }

    #[test]
    fn strips_codes() {
        assert_eq!(strip_code("[io error]: Cannot x"), "Cannot x");
        assert_eq!(strip_code("plain"), "plain");
    }
}
