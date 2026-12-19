//! Resolves `--printer` to a connection and builds the driver.

use stripsmith_model::{Cassette, Material, PT_P750W_ID, device_profile};
use stripsmith_printer::brother::status::{STATUS_HEADER, STATUS_LEN, Status};
use stripsmith_printer::{
    BrotherPt, CompletionPolicy, FakeProbe, PageCapabilities, PrinterState, PrinterUri,
    ProbeResult, ProbeSource, page_capabilities, transport::connector_for,
};

use crate::config::{Config, PrinterKind};
use crate::error::AppError;
use crate::printing::strip_code;

/// A printer chosen by name or URI, per print path. The P-touch path
/// never sees an `ipp://` URI and the page path only sees `ipp://`.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Ptouch(PtouchTarget),
    Page(PageTarget),
}

/// Brother P-touch over `tcp://` or a `file://` dump.
#[derive(Debug, Clone, PartialEq)]
pub struct PtouchTarget {
    /// Configuration name, or a sanitized URI; names state and lock files.
    pub name: String,
    pub uri: PrinterUri,
    /// Device profile id.
    pub device: String,
}

/// Page printer over `ipp://`.
#[derive(Debug, Clone, PartialEq)]
pub struct PageTarget {
    /// Configuration name, or a sanitized URI.
    pub name: String,
    pub uri: PrinterUri,
}

impl Target {
    pub fn name(&self) -> &str {
        match self {
            Self::Ptouch(t) => &t.name,
            Self::Page(t) => &t.name,
        }
    }

    pub fn uri(&self) -> &PrinterUri {
        match self {
            Self::Ptouch(t) => &t.uri,
            Self::Page(t) => &t.uri,
        }
    }

    pub fn kind(&self) -> PrinterKind {
        match self {
            Self::Ptouch(_) => PrinterKind::Ptouch,
            Self::Page(_) => PrinterKind::Page,
        }
    }

    /// Returns the P-touch target; a page printer fails with
    /// `[print error]: Unsupported <what> on page printer `name``.
    pub fn into_ptouch(self, what: &str) -> Result<PtouchTarget, AppError> {
        match self {
            Self::Ptouch(t) => Ok(t),
            Self::Page(t) => Err(AppError::Print(format!(
                "Unsupported {what} on page printer `{}`",
                t.name
            ))),
        }
    }

    /// Returns the page printer; a P-touch fails with
    /// `[print error]: Unsupported <what> on P-touch printer `name`: choose a
    /// page printer`.
    pub fn into_page(self, what: &str) -> Result<PageTarget, AppError> {
        match self {
            Self::Page(t) => Ok(t),
            Self::Ptouch(t) => Err(AppError::Print(format!(
                "Unsupported {what} on P-touch printer `{}`: choose a page printer",
                t.name
            ))),
        }
    }
}

impl PageTarget {
    /// Reads what the printer reports: state, media, formats. Contacts the
    /// printer and changes nothing there.
    pub fn capabilities(&self) -> Result<PageCapabilities, AppError> {
        page_capabilities(&self.uri).map_err(|e| AppError::PrinterUnavailable {
            headline: format!("Cannot reach `{}`", self.name),
            detail: Some(strip_code(&e.to_string()).to_owned()),
        })
    }
}

/// Resolves the `--printer` value. A value containing `://` is a URI whose
/// scheme gives the kind; the device of a P-touch comes from `device`,
/// else the configuration, else the default profile. `device` with a page
/// printer is a configuration error.
pub fn resolve(printer: Option<&str>, device: Option<&str>) -> Result<Target, AppError> {
    let (name, uri, kind, stored) = match printer.filter(|v| v.contains("://")) {
        Some(value) => {
            let uri = parse_uri(value)?;
            let kind = PrinterKind::of_uri(&uri);
            (sanitize(value), uri, kind, None)
        }
        None => {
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
            let uri = parse_uri(entry.uri())?;
            if PrinterKind::of_uri(&uri) != entry.kind() {
                return Err(AppError::Config(format!(
                    "Invalid URI `{}` for {} printer `{name}`, expected {}",
                    entry.uri(),
                    entry.kind(),
                    match entry.kind() {
                        PrinterKind::Page => "`ipp://`",
                        PrinterKind::Ptouch => "`tcp://` or `file://`",
                    }
                )));
            }
            let stored = entry.device().map(str::to_owned);
            (name, uri, entry.kind(), stored)
        }
    };
    Ok(match kind {
        PrinterKind::Ptouch => Target::Ptouch(PtouchTarget {
            name,
            uri,
            device: device
                .map(str::to_owned)
                .or(stored)
                .unwrap_or_else(|| PT_P750W_ID.to_owned()),
        }),
        PrinterKind::Page => {
            if let Some(id) = device {
                return Err(AppError::Config(format!(
                    "Unsupported device `{id}` for page printer `{name}`"
                )));
            }
            Target::Page(PageTarget { name, uri })
        }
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

/// Builds the P-touch driver for `target`.
///
/// Test hook, not a user feature: `STRIPSMITH_FAKE_PROBE` replaces the
/// network probe with a fixed answer, so tests run the tape checks against a
/// `file://` connector. Syntax: `unreachable`, or comma-separated
/// `state=idle|processing|stopped|unknown`, `width=MM`,
/// `reasons=keyword|keyword`, and `tape=MM:MEDIA:TAPE_COLOR:TEXT_COLOR`
/// (snake_case names, e.g. `tape=9:laminated:yellow:black`) for a tape
/// detected from the status block; it sets the width too unless `width`
/// is given. `model=HH` adds a status block with model code `HH` (hex,
/// e.g. `model=68`), `make=TEXT` an IPP `printer-make-and-model`.
pub fn open(target: &PtouchTarget) -> Result<BrotherPt, AppError> {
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
            "tape" => result.loaded_tape = Some(parse_fake_tape(v).ok_or_else(|| bad(part))?),
            "model" => {
                let code = u8::from_str_radix(v, 16).map_err(|_| bad(part))?;
                let mut raw = [0u8; STATUS_LEN];
                raw[..4].copy_from_slice(&STATUS_HEADER);
                raw[4] = code;
                result.cassette = Some(Status::decode(&raw).map_err(|_| bad(part))?);
            }
            "make" => result.make_and_model = Some(v.to_owned()),
            _ => return Err(bad(part)),
        }
    }
    if result.loaded_width_mm.is_none() {
        result.loaded_width_mm = result.loaded_tape.as_ref().map(|t| t.size);
    }
    Ok(FakeProbe::always(result))
}

fn parse_fake_tape(v: &str) -> Option<Cassette> {
    fn name<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
        serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
    }
    let mut parts = v.split(':');
    let size: f64 = parts.next()?.parse().ok()?;
    let tape = Cassette {
        size,
        material: Material {
            r#type: name(parts.next()?)?,
            color: name(parts.next()?)?,
            text_color: name(parts.next()?)?,
        },
    };
    (parts.next().is_none() && size.is_finite() && size > 0.0).then_some(tape)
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
        assert!(parse_fake("tape=17.7:heat_shrink:white:black").is_ok());
        assert!(parse_fake("tape=9:laminated:yellow").is_err());
        assert!(parse_fake("tape=9:paper:yellow:black").is_ok());
        assert!(parse_fake("tape=9:laminated:yellow:black:x").is_err());
        assert!(parse_fake("colour=red").is_err());
        assert!(parse_fake("model=68,make=Brother PT-P750W").is_ok());
        assert!(parse_fake("model=xyz").is_err());
    }
}
