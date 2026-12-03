//! Printer model detection: the model a probe reports, its device profile,
//! and the GitHub issue link for models the printer tables lack.
//!
//! Sources, in order: the model code of the raster status block (byte 4,
//! read over SNMP), then IPP `printer-make-and-model`. A detected model
//! wins over the configured one: its geometry is what the printer has.

use std::fmt;

use serde::Serialize;
use stripsmith_model::{
    DeviceProfile, ProfileWarning, device_profile_by_model, device_profile_by_status_code,
};
use stripsmith_printer::ProbeResult;

use crate::issue::Warning;

/// Where a detected model comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// Model code of the raster status block (byte 4).
    StatusBlock,
    /// IPP `printer-make-and-model`.
    Ipp,
}

/// Printer model of the printer tables that a probe reports.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DetectedModel {
    /// Device profile id, e.g. `brother-pt-p750w`.
    pub device: String,
    /// Display name, e.g. `Brother PT-P750W`.
    pub name: String,
    /// Model code of the status block, where one was read.
    pub status_code: Option<u8>,
    /// IPP `printer-make-and-model`, where IPP answered.
    pub make_and_model: Option<String>,
    pub source: ModelSource,
    /// Whether the model half-cuts between labels.
    pub supports_half_cut: bool,
    /// Values of the model that the sources leave unconfirmed.
    pub warnings: Vec<ProfileWarning>,
}

impl DetectedModel {
    fn new(
        profile: &DeviceProfile,
        status_code: Option<u8>,
        make_and_model: Option<String>,
        source: ModelSource,
    ) -> Self {
        Self {
            device: profile.id.clone(),
            name: profile.name.clone(),
            status_code,
            make_and_model,
            source,
            supports_half_cut: profile.supports_half_cut,
            warnings: profile.warnings.clone(),
        }
    }

    /// Returns the profile of the model.
    pub fn profile(&self) -> Option<DeviceProfile> {
        stripsmith_model::device_profile(&self.device)
    }

    /// Returns `Brother PT-P750W (status code 68h)` or `Brother PT-P750W
    /// (IPP)`.
    pub fn describe(&self) -> String {
        match (self.source, self.status_code) {
            (ModelSource::StatusBlock, Some(code)) => {
                format!("{} (status code {code:02X}h)", self.name)
            }
            _ => format!("{} (IPP)", self.name),
        }
    }
}

/// Model a probe reports that the printer tables lack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnsupportedModel {
    /// Model code of the status block, where one was read.
    pub status_code: Option<u8>,
    /// IPP `printer-make-and-model`, where IPP answered.
    pub make_and_model: Option<String>,
}

impl UnsupportedModel {
    /// Returns the link that opens a GitHub issue asking for support of
    /// the model, prefilled with title and body; `None` when the crate has
    /// no repository URL.
    pub fn issue_url(&self) -> Option<String> {
        self.issue_url_for(env!("CARGO_PKG_REPOSITORY"), env!("CARGO_PKG_VERSION"))
    }

    fn issue_url_for(&self, repository: &str, version: &str) -> Option<String> {
        let repository = repository.trim().trim_end_matches('/');
        if repository.is_empty() {
            return None;
        }
        let model = match (&self.make_and_model, self.status_code) {
            (Some(m), _) => m.clone(),
            (None, Some(code)) => format!("with status code {code:02X}h"),
            (None, None) => "unknown".to_owned(),
        };
        let title = format!("Support printer model {model}");
        let code = self
            .status_code
            .map_or_else(|| "not read".to_owned(), |c| format!("{c:02X}h"));
        let make = self.make_and_model.as_deref().unwrap_or("not reported");
        let body = format!(
            "Printer model: {model}\n\
             Status model code (status block byte 4): {code}\n\
             IPP printer-make-and-model: {make}\n\
             stripsmith version: {version}\n"
        );
        Some(format!(
            "{repository}/issues/new?title={}&body={}",
            percent_encode(&title),
            percent_encode(&body)
        ))
    }
}

impl fmt::Display for UnsupportedModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Unsupported printer model")?;
        if let Some(m) = &self.make_and_model {
            write!(f, " `{m}`")?;
        }
        match (self.status_code, self.make_and_model.is_some()) {
            (Some(code), true) => write!(f, " (status code {code:02X}h)"),
            (Some(code), false) => write!(f, " with status code {code:02X}h"),
            (None, _) => Ok(()),
        }
    }
}

/// Percent-encodes `s` for a URL query value: every byte outside the RFC
/// 3986 unreserved set (`A–Z a–z 0–9 - . _ ~`) becomes `%XX`.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reads the model from a probe answer. `Ok(None)`: the answer names no
/// model (no status block, no IPP make-and-model). The status block's
/// model code wins over the IPP name.
pub fn detect_model(probe: &ProbeResult) -> Result<Option<DetectedModel>, UnsupportedModel> {
    let make = probe.make_and_model.clone();
    let unsupported = |status_code| UnsupportedModel {
        status_code,
        make_and_model: make.clone(),
    };
    if let Some(code) = probe.model_code() {
        return match device_profile_by_status_code(code) {
            Some(p) => Ok(Some(DetectedModel::new(
                &p,
                Some(code),
                make.clone(),
                ModelSource::StatusBlock,
            ))),
            None => Err(unsupported(Some(code))),
        };
    }
    match make.as_deref() {
        None => Ok(None),
        Some(m) => match device_profile_by_model(m) {
            Some(p) => Ok(Some(DetectedModel::new(
                &p,
                None,
                make.clone(),
                ModelSource::Ipp,
            ))),
            None => Err(unsupported(None)),
        },
    }
}

/// Returns the warning for a detected model other than the configured
/// one, `None` when they agree.
pub fn mismatch_warning(configured: &DeviceProfile, detected: &DetectedModel) -> Option<Warning> {
    (configured.id != detected.device).then(|| {
        Warning::new(
            "printer",
            format!(
                "Detected {}, configured {}: printing uses detected model",
                detected.name, configured.name
            ),
        )
    })
}

/// Returns the profile to print with: the detected model's, else
/// `configured`. Warns when the two differ; refuses a model the printer
/// tables lack. `probe` `None`: no status channel or no answer.
pub fn effective_profile(
    configured: &DeviceProfile,
    probe: Option<&ProbeResult>,
    warnings: &mut Vec<Warning>,
) -> Result<DeviceProfile, UnsupportedModel> {
    let Some(detected) = probe.map(detect_model).transpose()?.flatten() else {
        return Ok(configured.clone());
    };
    warnings.extend(mismatch_warning(configured, &detected));
    Ok(detected.profile().unwrap_or_else(|| configured.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{PT_P750W_ID, device_profile};
    use stripsmith_printer::brother::status::{STATUS_HEADER, STATUS_LEN, Status};
    use stripsmith_printer::{PrinterState, ProbeSource};

    /// Returns a probe answer with a status block of model `code` and the
    /// IPP name `make`.
    fn probe(code: Option<u8>, make: Option<&str>) -> ProbeResult {
        let mut p = ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
        p.cassette = code.map(|c| {
            let mut raw = [0u8; STATUS_LEN];
            raw[..4].copy_from_slice(&STATUS_HEADER);
            raw[4] = c;
            Status::decode(&raw).unwrap()
        });
        p.make_and_model = make.map(str::to_owned);
        p
    }

    fn p750w() -> DeviceProfile {
        device_profile(PT_P750W_ID).unwrap()
    }

    #[test]
    fn status_code_detects_known_model() {
        let d = detect_model(&probe(Some(0x68), Some("Brother PT-P750W")))
            .unwrap()
            .unwrap();
        assert_eq!(d.device, PT_P750W_ID);
        assert_eq!(d.source, ModelSource::StatusBlock);
        assert_eq!(d.describe(), "Brother PT-P750W (status code 68h)");
        // The status block wins over a disagreeing IPP name.
        let d = detect_model(&probe(Some(0x68), Some("Brother PT-P710BT")))
            .unwrap()
            .unwrap();
        assert_eq!(d.device, PT_P750W_ID);
    }

    #[test]
    fn unknown_status_code_is_unsupported() {
        let e = detect_model(&probe(Some(0x7A), Some("Brother PT-D800W"))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Unsupported printer model `Brother PT-D800W` (status code 7Ah)"
        );
        let e = detect_model(&probe(Some(0x7A), None)).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Unsupported printer model with status code 7Ah"
        );
        let mut w = Vec::new();
        assert!(effective_profile(&p750w(), Some(&probe(Some(0x7A), None)), &mut w).is_err());
    }

    #[test]
    fn ipp_name_is_the_fallback() {
        let d = detect_model(&probe(None, Some("Brother PT-P710BT")))
            .unwrap()
            .unwrap();
        assert_eq!(d.device, "brother-pt-p710bt");
        assert_eq!(d.source, ModelSource::Ipp);
        assert!(!d.supports_half_cut);
        assert_eq!(d.describe(), "Brother PT-P710BT (IPP)");
        let e = detect_model(&probe(None, Some("Brother QL-820NWB"))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Unsupported printer model `Brother QL-820NWB`"
        );
        assert_eq!(detect_model(&probe(None, None)).unwrap(), None);
    }

    #[test]
    fn mismatch_warns_and_uses_detected_model() {
        let mut w = Vec::new();
        let p = effective_profile(
            &p750w(),
            Some(&probe(None, Some("Brother PT-P710BT"))),
            &mut w,
        )
        .unwrap();
        assert_eq!(p.id, "brother-pt-p710bt");
        assert_eq!(
            w.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "[printer warning]: Detected Brother PT-P710BT, configured Brother PT-P750W: printing uses detected model"
            ]
        );
        // Matching model: no warning.
        let mut w = Vec::new();
        let p = effective_profile(&p750w(), Some(&probe(Some(0x68), None)), &mut w).unwrap();
        assert_eq!((p.id.as_str(), w.len()), (PT_P750W_ID, 0));
    }

    #[test]
    fn unreachable_or_silent_keeps_configured_model() {
        let mut w = Vec::new();
        assert_eq!(
            effective_profile(&p750w(), None, &mut w).unwrap().id,
            PT_P750W_ID
        );
        let silent = probe(None, None);
        assert_eq!(
            effective_profile(&p750w(), Some(&silent), &mut w)
                .unwrap()
                .id,
            PT_P750W_ID
        );
        assert!(w.is_empty());
    }

    #[test]
    fn issue_url_is_prefilled_and_encoded() {
        let m = UnsupportedModel {
            status_code: Some(0x7A),
            make_and_model: Some("Brother PT-D800W".to_owned()),
        };
        let url = m
            .issue_url_for("https://github.com/example/stripsmith/", "1.2.3")
            .unwrap();
        assert_eq!(
            url,
            "https://github.com/example/stripsmith/issues/new\
             ?title=Support%20printer%20model%20Brother%20PT-D800W\
             &body=Printer%20model%3A%20Brother%20PT-D800W%0A\
             Status%20model%20code%20%28status%20block%20byte%204%29%3A%207Ah%0A\
             IPP%20printer-make-and-model%3A%20Brother%20PT-D800W%0A\
             stripsmith%20version%3A%201.2.3%0A"
        );
        assert_eq!(m.issue_url_for("", "1.2.3"), None);
        let url = m.issue_url().unwrap();
        assert!(url.starts_with(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues/new?title=")));
    }

    #[test]
    fn percent_encoding() {
        assert_eq!(percent_encode("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(percent_encode("a b&c=d?#/"), "a%20b%26c%3Dd%3F%23%2F");
        assert_eq!(percent_encode("ä\n"), "%C3%A4%0A");
    }
}
