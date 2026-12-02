//! `config.toml`: configured printers and the default printer.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use stripsmith_model::{PT_P750W_ID, device_profile};

use crate::error::AppError;
use crate::state::{config_dir, write_atomic};
use crate::target::parse_uri;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_printer: Option<String>,
    #[serde(default)]
    pub printers: BTreeMap<String, PrinterEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrinterEntry {
    pub uri: String,
    /// Device profile id; the P750W when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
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

/// Adds a printer to the configuration. The first printer becomes the
/// default, so later commands work without naming one.
pub fn add_printer(
    name: &str,
    uri: &str,
    device: Option<&str>,
    make_default: bool,
) -> Result<(), AppError> {
    if !valid_name(name) {
        return Err(AppError::Config(format!(
            "Invalid printer name `{name}`, expected letters, digits, `-`, `_` or `.`"
        )));
    }
    parse_uri(uri)?;
    let device = device.unwrap_or(PT_P750W_ID).to_owned();
    if device_profile(&device).is_none() {
        return Err(AppError::Config(format!("Unknown device `{device}`")));
    }
    let mut config = Config::load()?;
    if config.printers.contains_key(name) {
        return Err(AppError::Config(format!("Duplicate printer `{name}`")));
    }
    config.printers.insert(
        name.to_owned(),
        PrinterEntry {
            uri: uri.to_owned(),
            device: Some(device),
        },
    );
    if make_default || config.default_printer.is_none() {
        config.default_printer = Some(name.to_owned());
    }
    config.save()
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
}
