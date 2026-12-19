//! `config.toml`: configured printers and the default printer.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use stripsmith_model::{DEFAULT_RESOLUTION, DeviceProfile, PT_P750W_ID, device_profile};
use stripsmith_printer::{
    Error as PrinterError, Printer, PrinterUri, ProbeResult, page_capabilities,
};

use crate::error::AppError;
use crate::issue::Warning;
use crate::model::{DetectedModel, detect_model, mismatch_warning};
use crate::state::{config_dir, write_atomic};
use crate::target::{PtouchTarget, open, parse_uri};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_printer: Option<String>,
    #[serde(default)]
    pub printers: BTreeMap<String, PrinterEntry>,
}

/// One configured printer. The kind decides the print path: raster jobs
/// to a Brother P-touch, or page jobs over IPP.
///
/// TOML form: `kind = "ptouch"` or `kind = "page"` beside `uri` (and
/// `device` for a P-touch). Configurations written before page printers
/// have no `kind`: the URI scheme gives it (`ipp://`: page printer, a
/// stale `device` dropped; otherwise P-touch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "EntryWire", into = "EntryWire")]
pub enum PrinterEntry {
    /// Brother P-touch over `tcp://` or a `file://` dump.
    Ptouch {
        uri: String,
        /// Device profile id: the detected model when the printer was
        /// added, or the user's choice; the P750W when absent.
        device: Option<String>,
    },
    /// Page printer over `ipp://`: a CUPS queue or a driverless printer.
    Page { uri: String },
}

/// Kind of a configured printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrinterKind {
    Ptouch,
    Page,
}

impl PrinterKind {
    /// Returns the kind a URI's scheme selects: `ipp://` prints pages,
    /// `tcp://` and `file://` P-touch raster.
    pub fn of_uri(uri: &PrinterUri) -> Self {
        match uri {
            PrinterUri::Ipp { .. } => Self::Page,
            PrinterUri::Tcp { .. } | PrinterUri::File { .. } => Self::Ptouch,
        }
    }

    /// Returns `ptouch` or `page`, as in `config.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ptouch => "ptouch",
            Self::Page => "page",
        }
    }
}

impl fmt::Display for PrinterKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PrinterEntry {
    pub fn uri(&self) -> &str {
        match self {
            Self::Ptouch { uri, .. } | Self::Page { uri } => uri,
        }
    }

    pub fn kind(&self) -> PrinterKind {
        match self {
            Self::Ptouch { .. } => PrinterKind::Ptouch,
            Self::Page { .. } => PrinterKind::Page,
        }
    }

    /// Returns the stored device profile id of a P-touch; `None` for a
    /// P-touch without one and for a page printer.
    pub fn device(&self) -> Option<&str> {
        match self {
            Self::Ptouch { device, .. } => device.as_deref(),
            Self::Page { .. } => None,
        }
    }
}

/// TOML form of [`PrinterEntry`].
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<PrinterKind>,
    uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
}

impl TryFrom<EntryWire> for PrinterEntry {
    type Error = String;

    fn try_from(w: EntryWire) -> Result<Self, String> {
        let Some(kind) = w.kind else {
            return Ok(if is_ipp(&w.uri) {
                Self::Page { uri: w.uri }
            } else {
                Self::Ptouch {
                    uri: w.uri,
                    device: w.device,
                }
            });
        };
        match (kind, w.device) {
            (PrinterKind::Ptouch, device) => Ok(Self::Ptouch { uri: w.uri, device }),
            (PrinterKind::Page, None) => Ok(Self::Page { uri: w.uri }),
            (PrinterKind::Page, Some(_)) => Err("Unexpected `device` for page printer".to_owned()),
        }
    }
}

/// Tells whether `uri` has the `ipp` scheme, as [`PrinterUri`] parses it.
fn is_ipp(uri: &str) -> bool {
    uri.trim()
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("ipp://"))
}

impl From<PrinterEntry> for EntryWire {
    fn from(e: PrinterEntry) -> Self {
        let kind = Some(e.kind());
        match e {
            PrinterEntry::Ptouch { uri, device } => Self { kind, uri, device },
            PrinterEntry::Page { uri } => Self {
                kind,
                uri,
                device: None,
            },
        }
    }
}

fn path() -> PathBuf {
    config_dir().join("config.toml")
}

impl Config {
    /// Reads `config.toml`; a missing file yields the empty configuration.
    pub fn load() -> Result<Self, AppError> {
        let path = path();
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                AppError::Config(format!(
                    "Invalid `{}`: {}",
                    path.display(),
                    e.message().trim()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(AppError::io(&path, e)),
        }
    }

    /// Writes `config.toml` atomically.
    pub fn save(&self) -> Result<(), AppError> {
        let text = toml::to_string_pretty(self)
            .map_err(|e| AppError::Config(format!("Cannot serialize configuration: {e}")))?;
        write_atomic(&path(), text.as_bytes())
    }

    /// Returns the resolution of the default printer's model: its stored
    /// device, the PT-P750W when it has none. `None` without a default
    /// printer, for a page printer (new templates are tape) or for an
    /// unknown device id.
    pub fn default_printer_dpi(&self) -> Option<u32> {
        match self.printers.get(self.default_printer.as_deref()?)? {
            PrinterEntry::Ptouch { device, .. } => {
                device_profile(device.as_deref().unwrap_or(PT_P750W_ID)).map(|p| p.dpi())
            }
            PrinterEntry::Page { .. } => None,
        }
    }
}

/// Returns the resolution of new templates: the default printer's
/// ([`Config::default_printer_dpi`]), else [`DEFAULT_RESOLUTION`]. An unreadable
/// configuration counts as none: creating a template does not depend on it.
pub fn default_dpi() -> u32 {
    Config::load()
        .ok()
        .and_then(|c| c.default_printer_dpi())
        .unwrap_or(DEFAULT_RESOLUTION)
}

/// Returns whether `name` is usable as a printer name. Names end up in state
/// file names, so only portable characters pass.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// How [`add_printer`] picks the device profile of a printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChoice {
    /// Stores the model the printer reports; `fallback` (default: the
    /// PT-P750W) when it reports none or cannot be reached.
    Detect { fallback: Option<String> },
    /// Stores this profile id; warns when the printer reports another
    /// model.
    Fixed(String),
}

impl DeviceChoice {
    /// Returns the profile id stored when detection gives none.
    fn manual(&self) -> &str {
        match self {
            Self::Detect { fallback } => fallback.as_deref().unwrap_or(PT_P750W_ID),
            Self::Fixed(id) => id,
        }
    }
}

/// Result of [`add_printer`].
#[derive(Debug, Clone, Serialize)]
pub struct AddPrinterOutcome {
    pub name: String,
    pub added: AddedPrinter,
    pub warnings: Vec<Warning>,
}

/// What [`add_printer`] stored and learned, per printer kind.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AddedPrinter {
    Ptouch {
        /// Stored device profile id.
        device: String,
        /// Model the printer reported; `None` when unreachable, without
        /// status channel (`file://`) or silent about its model.
        detected: Option<DetectedModel>,
    },
    Page {
        /// `printer-make-and-model`; `None` when unreachable or silent.
        make_and_model: Option<String>,
    },
}

/// Adds a printer to the configuration; the URI scheme selects the kind
/// (`ipp://`: page printer, `tcp://` and `file://`: P-touch).
///
/// A P-touch is probed first (see [`DeviceChoice`]); one that reports a
/// model the printer tables lack is refused with
/// [`AppError::UnsupportedModel`]. A page printer gets a capabilities
/// read that warns when it fails; [`DeviceChoice::Fixed`] refuses it. The
/// first printer becomes the default, so later commands work without
/// naming one.
pub fn add_printer(
    name: &str,
    uri: &str,
    choice: &DeviceChoice,
    make_default: bool,
) -> Result<AddPrinterOutcome, AppError> {
    if !valid_name(name) {
        return Err(AppError::Config(format!(
            "Invalid printer name `{name}`, expected letters, digits, `-`, `_` or `.`"
        )));
    }
    let parsed = parse_uri(uri)?;
    let duplicate = |config: &Config| {
        config
            .printers
            .contains_key(name)
            .then(|| AppError::Config(format!("Duplicate printer `{name}`")))
    };
    // Checked before the probe too, which can take seconds.
    if let Some(e) = duplicate(&Config::load()?) {
        return Err(e);
    }
    let (entry, added, warnings) = match PrinterKind::of_uri(&parsed) {
        PrinterKind::Ptouch => {
            let manual = choice.manual();
            let Some(manual_profile) = device_profile(manual) else {
                return Err(AppError::Config(format!("Unknown device `{manual}`")));
            };
            let target = PtouchTarget {
                name: name.to_owned(),
                uri: parsed,
                device: manual_profile.id.clone(),
            };
            let probe = open(&target)?.probe();
            let (device, detected, warnings) = pick_device(choice, &manual_profile, probe)?;
            (
                PrinterEntry::Ptouch {
                    uri: uri.to_owned(),
                    device: Some(device.clone()),
                },
                AddedPrinter::Ptouch { device, detected },
                warnings,
            )
        }
        PrinterKind::Page => {
            if let DeviceChoice::Fixed(id) = choice {
                return Err(AppError::Config(format!(
                    "Unsupported device `{id}` for page printer `{name}`"
                )));
            }
            let (make_and_model, warnings) = match page_capabilities(&parsed) {
                Ok(caps) => (caps.make_and_model, Vec::new()),
                Err(e) => (
                    None,
                    vec![Warning::new(
                        "printer",
                        format!(
                            "Cannot read page printer capabilities: {}",
                            strip_code(&e.to_string())
                        ),
                    )],
                ),
            };
            (
                PrinterEntry::Page {
                    uri: uri.to_owned(),
                },
                AddedPrinter::Page { make_and_model },
                warnings,
            )
        }
    };
    let mut config = Config::load()?;
    if let Some(e) = duplicate(&config) {
        return Err(e);
    }
    config.printers.insert(name.to_owned(), entry);
    if make_default || config.default_printer.is_none() {
        config.default_printer = Some(name.to_owned());
    }
    config.save()?;
    Ok(AddPrinterOutcome {
        name: name.to_owned(),
        added,
        warnings,
    })
}

/// Returns the profile id to store, the detected model and the warnings,
/// from the probe answer of a printer being added. `manual`: the profile
/// of [`DeviceChoice::manual`].
fn pick_device(
    choice: &DeviceChoice,
    manual: &DeviceProfile,
    probe: Result<Option<ProbeResult>, PrinterError>,
) -> Result<(String, Option<DetectedModel>, Vec<Warning>), AppError> {
    let mut warnings = Vec::new();
    let cannot = |why: &str| {
        Warning::new(
            "printer",
            format!("Cannot detect printer model: {why}, using {}", manual.name),
        )
    };
    let detected = match probe {
        Ok(Some(probe)) => match detect_model(&probe) {
            Ok(Some(d)) => Some(d),
            Ok(None) => {
                warnings.push(cannot("printer reports none"));
                None
            }
            Err(m) => return Err(AppError::UnsupportedModel(m)),
        },
        Ok(None) => {
            if matches!(choice, DeviceChoice::Detect { .. }) {
                warnings.push(cannot("no status channel"));
            }
            None
        }
        Err(e) => {
            warnings.push(cannot(strip_code(&e.to_string())));
            None
        }
    };
    let device = match (choice, &detected) {
        (DeviceChoice::Detect { .. }, Some(d)) => d.device.clone(),
        (DeviceChoice::Fixed(_), Some(d)) => {
            warnings.extend(mismatch_warning(manual, d));
            manual.id.clone()
        }
        (_, None) => manual.id.clone(),
    };
    Ok((device, detected, warnings))
}

/// Removes a leading `[error code]: ` for nesting one message in another.
fn strip_code(msg: &str) -> &str {
    match msg.strip_prefix('[').and_then(|m| m.split_once("]: ")) {
        Some((_, rest)) => rest,
        None => msg,
    }
}

/// Removes a printer; it stops being the default.
pub fn remove_printer(name: &str) -> Result<(), AppError> {
    let mut config = Config::load()?;
    if config.printers.remove(name).is_none() {
        return Err(AppError::Config(format!("Unknown printer `{name}`")));
    }
    if config.default_printer.as_deref() == Some(name) {
        config.default_printer = None;
    }
    config.save()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printer_names() {
        assert!(valid_name("p750w"));
        assert!(valid_name("office-1_a.b"));
        assert!(!valid_name(""));
        assert!(!valid_name(".hidden"));
        assert!(!valid_name("a/b"));
        assert!(!valid_name("a b"));
    }

    fn named(make: &str) -> Result<Option<ProbeResult>, PrinterError> {
        let mut p = ProbeResult::new(
            stripsmith_printer::PrinterState::Idle,
            stripsmith_printer::ProbeSource::Ipp,
        );
        p.make_and_model = Some(make.to_owned());
        Ok(Some(p))
    }

    #[test]
    fn added_printer_takes_detected_model() {
        let p750w = device_profile(PT_P750W_ID).unwrap();
        let detect = DeviceChoice::Detect { fallback: None };
        let (device, detected, warnings) =
            pick_device(&detect, &p750w, named("Brother PT-P710BT")).unwrap();
        assert_eq!(device, "brother-pt-p710bt");
        assert_eq!(detected.unwrap().device, "brother-pt-p710bt");
        assert!(warnings.is_empty());

        // An explicit choice stays, with a warning naming both models.
        let fixed = DeviceChoice::Fixed(PT_P750W_ID.to_owned());
        let (device, _, warnings) =
            pick_device(&fixed, &p750w, named("Brother PT-P710BT")).unwrap();
        assert_eq!(device, PT_P750W_ID);
        assert_eq!(
            warnings[0].message,
            "Detected Brother PT-P710BT, configured Brother PT-P750W: printing uses detected model"
        );

        let e = pick_device(&detect, &p750w, named("Brother PT-D800W")).unwrap_err();
        assert_eq!(
            e.to_string(),
            "[printer error]: Unsupported printer model `Brother PT-D800W`"
        );
        assert!(e.issue_url().is_some());
    }

    #[test]
    fn default_printer_sets_new_template_dpi() {
        let entry = |device: Option<&str>| PrinterEntry::Ptouch {
            uri: "file:///dev/null".to_owned(),
            device: device.map(str::to_owned),
        };
        let mut config = Config::default();
        assert_eq!(config.default_printer_dpi(), None);
        config
            .printers
            .insert("a".into(), entry(Some("brother-pt-p950nw")));
        config.printers.insert("b".into(), entry(None));
        config.printers.insert("c".into(), entry(Some("acme-9000")));
        config.printers.insert(
            "d".into(),
            PrinterEntry::Page {
                uri: "ipp://localhost:631/printers/q".to_owned(),
            },
        );
        assert_eq!(config.default_printer_dpi(), None);
        for (name, dpi) in [("a", Some(360)), ("b", Some(180)), ("c", None), ("d", None)] {
            config.default_printer = Some(name.to_owned());
            assert_eq!(config.default_printer_dpi(), dpi, "{name}");
        }
    }

    /// Entries written before page printers have no `kind`: the URI
    /// scheme gives it. An `ipp://` entry stored as a P-touch by older
    /// versions becomes a page printer without its stale device.
    #[test]
    fn entry_without_kind_takes_kind_from_uri() {
        let config: Config = toml::from_str(
            r#"
default_printer = "p750w"

[printers.p750w]
uri = "tcp://printer.local"
device = "brother-pt-p750w"

[printers.dump]
uri = "file:///tmp/dump.bin"

[printers.laser]
uri = "ipp://laser.local:631/ipp/print"
device = "brother-pt-p750w"
"#,
        )
        .unwrap();
        assert_eq!(
            config.printers["p750w"],
            PrinterEntry::Ptouch {
                uri: "tcp://printer.local".to_owned(),
                device: Some(PT_P750W_ID.to_owned()),
            }
        );
        assert_eq!(config.printers["dump"].kind(), PrinterKind::Ptouch);
        assert_eq!(config.printers["dump"].device(), None);
        assert_eq!(
            config.printers["laser"],
            PrinterEntry::Page {
                uri: "ipp://laser.local:631/ipp/print".to_owned(),
            }
        );
        // Saving writes the kind and drops the stale device.
        let text = toml::to_string_pretty(&config).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.printers, config.printers);
        let raw: toml::Table = toml::from_str(&text).unwrap();
        let laser = raw["printers"]["laser"].as_table().unwrap();
        assert_eq!(laser["kind"].as_str(), Some("page"));
        assert!(!laser.contains_key("device"), "{text}");
    }

    #[test]
    fn entries_round_trip() {
        let mut config = Config {
            default_printer: Some("office".to_owned()),
            ..Config::default()
        };
        config.printers.insert(
            "p750w".into(),
            PrinterEntry::Ptouch {
                uri: "tcp://printer.local".to_owned(),
                device: Some(PT_P750W_ID.to_owned()),
            },
        );
        config.printers.insert(
            "office".into(),
            PrinterEntry::Page {
                uri: "ipp://localhost:631/printers/Office".to_owned(),
            },
        );
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("kind = \"page\""), "{text}");
        assert!(text.contains("kind = \"ptouch\""), "{text}");
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.printers, config.printers);
        assert_eq!(back.default_printer, config.default_printer);
    }

    #[test]
    fn page_entry_refuses_device() {
        let e = toml::from_str::<Config>(
            r#"
[printers.office]
kind = "page"
uri = "ipp://localhost:631/printers/Office"
device = "brother-pt-p750w"
"#,
        )
        .unwrap_err();
        assert!(
            e.message().contains("Unexpected `device` for page printer"),
            "{e}"
        );
        assert!(
            toml::from_str::<Config>("[printers.x]\nkind = \"fax\"\nuri = \"ipp://h\"\n").is_err()
        );
    }

    #[test]
    fn unreachable_printer_keeps_manual_choice() {
        let h500 = device_profile("brother-pt-h500").unwrap();
        let detect = DeviceChoice::Detect {
            fallback: Some(h500.id.clone()),
        };
        let unreachable = Err(PrinterError::Unreachable {
            host: "printer.local".to_owned(),
            timeout: std::time::Duration::from_secs(5),
        });
        let (device, detected, warnings) = pick_device(&detect, &h500, unreachable).unwrap();
        assert_eq!((device.as_str(), detected), ("brother-pt-h500", None));
        assert_eq!(
            warnings[0].to_string(),
            "[printer warning]: Cannot detect printer model: Cannot reach printer at printer.local: \
             no answer within 5 s (asleep or off), using Brother PT-H500"
        );
        let (device, _, warnings) = pick_device(&detect, &h500, Ok(None)).unwrap();
        assert_eq!(device, "brother-pt-h500");
        assert_eq!(
            warnings[0].message,
            "Cannot detect printer model: no status channel, using Brother PT-H500"
        );
    }
}
