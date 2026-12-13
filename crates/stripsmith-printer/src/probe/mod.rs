//! Printer status over the network: IPP Get-Printer-Attributes first, SNMP
//! as fallback.
//!
//! The raw print port never answers on the PT-P750W (no `ESC i S` reply,
//! no status during printing; plan, "Tape detection"), so state, reasons
//! and the loaded tape width come from these side channels. Media kind and
//! colours come from the raster status block that SNMP serves under a
//! Brother OID (plan, "Cassette detection over SNMP"); IPP stays the source
//! of state, reasons and job completion.

pub mod ipp;
pub mod snmp;

use std::collections::VecDeque;
use std::time::Duration;

use stripsmith_model::{Cassette, DeviceProfile};

use crate::brother::{cassette, status::Status};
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
    /// Raster status block (manual pp. 23–30) read over SNMP, when the
    /// printer served one. Kept for display while the printer is stopped.
    pub cassette: Option<Status>,
    /// Cassette the status block describes: size, material and colours. Cleared
    /// with `loaded_width_mm` while the printer is stopped or blocked.
    pub loaded_tape: Option<Cassette>,
    /// IPP `printer-make-and-model`, e.g. `Brother PT-P750W`.
    pub make_and_model: Option<String>,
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
            cassette: None,
            loaded_tape: None,
            make_and_model: None,
        }
    }

    /// Returns the model code of the status block (byte 4), if one was
    /// read.
    pub fn model_code(&self) -> Option<u8> {
        self.cassette.as_ref().map(|c| c.model.code)
    }

    /// Clears `loaded_width_mm` and `loaded_tape` when the printer is
    /// stopped or reports a blocking reason. With the cover open the
    /// PT-P750W reports a bogus `media-ready` of 24 mm over IPP although
    /// 9 mm tape is loaded; SNMP reports no tape. `media_name` and
    /// `cassette` stay for display.
    pub(crate) fn without_width_if_blocked(mut self) -> Self {
        if self.state == PrinterState::Stopped || !self.blocking_reasons().is_empty() {
            self.loaded_width_mm = None;
            self.loaded_tape = None;
        }
        self
    }

    /// Adds a status block and the tape it describes, read with the profile
    /// of the model the block names; see [`ProbeResult::with_cassette_for`].
    pub fn with_cassette(self, status: Option<Status>) -> Self {
        self.with_cassette_for(status, None)
    }

    /// Adds a status block and the tape it describes. Widths come from the
    /// tape rows of the model the block names (byte 4), else of `fallback`,
    /// the configured model. The width from IPP (exact for tubes, e.g.
    /// `roll_current_17.7x0mm`) resolves the tube size; the status block
    /// alone gives a whole-mm code (18 for HS 17.7 mm), and SNMP's media
    /// name rounds the same way (`18mm(0.70")`). The detected tape's width
    /// replaces `loaded_width_mm`, so width checks and tape checks agree.
    pub fn with_cassette_for(
        mut self,
        status: Option<Status>,
        fallback: Option<&DeviceProfile>,
    ) -> Self {
        let hint = self
            .loaded_width_mm
            .or_else(|| self.media_name.as_deref().and_then(width_from_media_name));
        self.loaded_tape = status.as_ref().and_then(|s| {
            let profile = cassette::profile_for(s, fallback);
            cassette::loaded_tape(s, profile.as_ref(), hint)
        });
        if let Some(t) = &self.loaded_tape {
            self.loaded_width_mm = Some(t.size);
        }
        self.cassette = status;
        self.without_width_if_blocked()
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

/// Timeout of each attempt of the status block GET after a successful IPP
/// probe. The block is an extra; a printer without SNMP costs this twice
/// once, then the probe stops asking.
pub const CASSETTE_TIMEOUT: Duration = Duration::from_secs(2);

/// Probe over the network: IPP on port 631, then SNMP v2c on port 161.
/// Every probe also reads the raster status block over SNMP for the loaded
/// cassette.
#[derive(Debug, Clone)]
pub struct NetworkProbe {
    pub ipp: ipp::IppClient,
    pub host: String,
    pub community: String,
    pub timeout: Duration,
    /// Reads the status block after IPP answered.
    pub read_cassette: bool,
    /// Configured model: reads a status block whose model code the printer
    /// tables lack.
    pub profile: Option<DeviceProfile>,
    /// Set after the status block GET got no reply; later probes skip it.
    snmp_silent: bool,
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
            read_cassette: true,
            profile: None,
            snmp_silent: false,
        }
    }

    /// Sets the configured model, the fallback for unknown model codes.
    pub fn with_profile(mut self, profile: DeviceProfile) -> Self {
        self.profile = Some(profile);
        self
    }

    /// Reads the status block; `None` when SNMP gives none. A malformed
    /// block is dropped: IPP state stays usable without it.
    fn cassette(&mut self) -> Option<Status> {
        if !self.read_cassette || self.snmp_silent {
            return None;
        }
        let timeout = self.timeout.min(CASSETTE_TIMEOUT);
        match snmp::read_status_block(&self.host, &self.community, timeout) {
            Ok(block) => block,
            Err(Error::Io { .. }) => {
                self.snmp_silent = true;
                None
            }
            Err(_) => None,
        }
    }
}

impl Probe for NetworkProbe {
    fn probe(&mut self) -> Result<ProbeResult> {
        let ipp_err = match self.ipp.probe() {
            Ok(r) => {
                let block = self.cassette();
                return Ok(r.with_cassette_for(block, self.profile.as_ref()));
            }
            Err(e) => e,
        };
        // A printer that does not even accept the IPP connection is asleep
        // or off; SNMP over UDP would only add another timeout.
        if matches!(ipp_err, Error::Unreachable { .. }) {
            return Err(ipp_err);
        }
        snmp::probe(
            &self.host,
            &self.community,
            self.timeout,
            self.profile.as_ref(),
        )
        .map_err(|snmp_err| {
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
