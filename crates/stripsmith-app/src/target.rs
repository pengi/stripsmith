//! Resolves `--printer` to a connection and builds the driver.

use stripsmith_model::{PT_P750W_ID, device_profile};
use stripsmith_printer::{
    BrotherPt, CompletionPolicy, FakeProbe, PrinterState, PrinterUri, ProbeResult, ProbeSource,
    transport::connector_for,
};

use crate::config::Config;
use crate::error::AppError;

/// A printer chosen by name or URI.
#[derive(Debug, Clone)]
pub struct Target {
    /// Configuration name, or a sanitized URI; names state and lock files.
    pub name: String,
    pub uri: PrinterUri,
    pub device: String,
}

/// Resolves the `--printer` value. A value containing `://` is a URI; the
/// device comes from `device`, else the default profile.
pub fn resolve(printer: Option<&str>, device: Option<&str>) -> Result<Target, AppError> {
    if let Some(value) = printer.filter(|v| v.contains("://")) {
        return Ok(Target {
            name: sanitize(value),
            uri: parse_uri(value)?,
            device: device.unwrap_or(PT_P750W_ID).to_owned(),
        });
    }
    let config = Config::load()?;
    let name = match printer {
        Some(n) => n.to_owned(),
        None => config.default_printer.clone().ok_or_else(|| {
            AppError::Config(
                "Missing printer: add one with `stripsmith printers add` or pass `--printer`"
                    .to_owned(),
            )
        })?,
    };
    let entry = config
        .printers
        .get(&name)
        .ok_or_else(|| AppError::Config(format!("Unknown printer `{name}`")))?;
    Ok(Target {
        uri: parse_uri(&entry.uri)?,
        device: device
            .map(str::to_owned)
            .or_else(|| entry.device.clone())
            .unwrap_or_else(|| PT_P750W_ID.to_owned()),
        name,
    })
}

pub fn parse_uri(s: &str) -> Result<PrinterUri, AppError> {
    s.parse::<PrinterUri>().map_err(AppError::from)
}

/// Replaces characters that are unsafe in file names.
fn sanitize(uri: &str) -> String {
    uri.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Builds the driver for `target`.
///
/// Test hook, not a user feature: `STRIPSMITH_FAKE_PROBE` replaces the
/// network probe with a fixed answer, so tests run the tape checks against a
/// `file://` connector. Syntax: `unreachable`, or comma-separated
/// `state=idle|processing|stopped|unknown`, `width=MM`,
/// `reasons=keyword|keyword`.
pub fn open(target: &Target) -> Result<BrotherPt, AppError> {
    let profile = device_profile(&target.device)
        .ok_or_else(|| AppError::Config(format!("Unknown device `{}`", target.device)))?;
    let Some(spec) = std::env::var("STRIPSMITH_FAKE_PROBE")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return Ok(BrotherPt::new(&target.uri, profile));
    };
    let mut printer = BrotherPt::with_parts(
        connector_for(&target.uri),
        profile,
        Some(Box::new(parse_fake(&spec)?)),
    );
    // The fake never shows a job as processing; skip the idle grace wait.
    printer.set_completion_policy(CompletionPolicy {
        poll_interval: std::time::Duration::from_millis(1),
        min_timeout: std::time::Duration::from_millis(50),
        mm_per_sec: 1e6,
        idle_grace: std::time::Duration::ZERO,
    });
    Ok(printer)
}

fn parse_fake(spec: &str) -> Result<FakeProbe, AppError> {
    if spec == "unreachable" {
        return Ok(FakeProbe::new([Err(
            "Cannot reach printer: fake probe".to_owned()
        )]));
    }
    let bad = |what: &str| AppError::usage(format!("Invalid STRIPSMITH_FAKE_PROBE {what}"));
    let mut result = ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
    for part in spec.split(',').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=').ok_or_else(|| bad(part))?;
        match k {
            "state" => {
                result.state = match v {
                    "idle" => PrinterState::Idle,
                    "processing" => PrinterState::Processing,
                    "stopped" => PrinterState::Stopped,
                    "unknown" => PrinterState::Unknown,
                    _ => return Err(bad(part)),
                }
            }
            "width" => result.loaded_width_mm = Some(v.parse().map_err(|_| bad(part))?),
            "reasons" => result.reasons = v.split('|').map(str::to_owned).collect(),
            _ => return Err(bad(part)),
        }
    }
    Ok(FakeProbe::always(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_names_are_sanitized() {
        assert_eq!(sanitize("tcp://host:9100"), "tcp___host_9100");
        assert_eq!(sanitize("file:///tmp/a b.bin"), "file____tmp_a_b.bin");
    }

    #[test]
    fn fake_probe_spec() {
        assert!(parse_fake("unreachable").is_ok());
        assert!(parse_fake("state=idle,width=12,reasons=cover-open|media-low").is_ok());
        let err = parse_fake("state=asleep").unwrap_err();
        assert_eq!(
            err.to_string(),
            "[usage error]: Invalid STRIPSMITH_FAKE_PROBE state=asleep"
        );
        assert!(parse_fake("width=x").is_err());
        assert!(parse_fake("colour=red").is_err());
    }
}
