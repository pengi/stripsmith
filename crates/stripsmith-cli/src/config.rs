//! `config.toml`: configured printers and the default printer.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CliError;
use crate::state::{config_dir, write_atomic};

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
    pub fn load() -> Result<Self, CliError> {
        let path = path();
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                CliError::Config(format!(
                    "Invalid `{}`: {}",
                    path.display(),
                    e.message().trim()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(CliError::io(&path, e)),
        }
    }

    pub fn save(&self) -> Result<(), CliError> {
        let text = toml::to_string_pretty(self)
            .map_err(|e| CliError::Config(format!("Cannot serialize configuration: {e}")))?;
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
