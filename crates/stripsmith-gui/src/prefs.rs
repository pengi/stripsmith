//! UI preferences kept across sessions through eframe persistence: theme,
//! zoom mode, recently used files, the selected printer, the MCP
//! endpoint settings and the outline panel.

use std::path::{Path, PathBuf};

use eframe::egui::ThemePreference;
use serde::{Deserialize, Serialize};

use crate::outline;

/// Storage key of [`Prefs`].
pub const KEY: &str = "stripsmith-prefs";
/// Length of the recent files list.
pub const MAX_RECENT: usize = 10;

/// Theme choice as stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl From<ThemePreference> for ThemeChoice {
    fn from(p: ThemePreference) -> Self {
        match p {
            ThemePreference::System => ThemeChoice::System,
            ThemePreference::Light => ThemeChoice::Light,
            ThemePreference::Dark => ThemeChoice::Dark,
        }
    }
}

impl From<ThemeChoice> for ThemePreference {
    fn from(c: ThemeChoice) -> Self {
        match c {
            ThemeChoice::System => ThemePreference::System,
            ThemeChoice::Light => ThemePreference::Light,
            ThemeChoice::Dark => ThemePreference::Dark,
        }
    }
}

/// Zoom applied to documents as they open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ZoomMode {
    /// Fits the label to the canvas.
    #[default]
    Fit,
    /// Fixed zoom factor; 1 is physical size.
    Fixed { zoom: f32 },
}

/// Default port of the MCP endpoint.
pub const DEFAULT_MCP_PORT: u16 = 7413;

/// Reason the endpoint refuses to start with a restriction and no folder.
pub const MISSING_ROOT: &str = "[settings error]: Missing folder for restricted AI file access";

/// Settings of the GUI's MCP endpoint ("AI access").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpPrefs {
    /// Serves the stripsmith tools on 127.0.0.1.
    pub enabled: bool,
    pub port: u16,
    /// Offers the printer tools; they consume tape. Applies to open AI
    /// sessions without a restart.
    pub allow_print: bool,
    /// Confines the file paths of the AI's tools to [`McpPrefs::root`].
    pub restrict_root: bool,
    /// Folder of [`McpPrefs::restrict_root`]; kept while the restriction
    /// is off.
    pub root: Option<PathBuf>,
}

impl Default for McpPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_MCP_PORT,
            allow_print: false,
            restrict_root: false,
            root: None,
        }
    }
}

impl McpPrefs {
    /// Returns the folder the AI's file access is confined to, `Ok(None)`
    /// when unrestricted. A restriction without a folder (a hand-edited
    /// preferences file; the settings dialog cannot produce it) is an
    /// error: `None` would mean unrestricted.
    pub fn effective_root(&self) -> Result<Option<PathBuf>, String> {
        match (self.restrict_root, &self.root) {
            (false, _) => Ok(None),
            (true, Some(root)) => Ok(Some(root.clone())),
            (true, None) => Err(MISSING_ROOT.to_owned()),
        }
    }
}

/// View settings of the outline panel. Preferences of older versions
/// load with the defaults for the keys they lack.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutlinePrefs {
    /// Shows the panel.
    pub visible: bool,
    /// Width of the panel, points.
    pub width: f32,
}

impl Default for OutlinePrefs {
    fn default() -> Self {
        Self {
            visible: true,
            width: outline::DEFAULT_WIDTH,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: ThemeChoice,
    pub zoom: ZoomMode,
    /// Most recent first, at most [`MAX_RECENT`].
    pub recent: Vec<PathBuf>,
    /// Printer selected last; the configured default when absent.
    pub printer: Option<String>,
    pub mcp: McpPrefs,
    pub outline: OutlinePrefs,
}

/// Moves `path` to the front of `recent`, dropping the oldest entries
/// beyond [`MAX_RECENT`].
pub fn push_recent(recent: &mut Vec<PathBuf>, path: &Path) {
    recent.retain(|p| p != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(MAX_RECENT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_list_moves_to_front_and_caps() {
        let mut r = Vec::new();
        for i in 0..12 {
            push_recent(&mut r, Path::new(&format!("/t/{i}.strip")));
        }
        push_recent(&mut r, Path::new("/t/5.strip"));
        assert_eq!(r.len(), MAX_RECENT);
        assert_eq!(r[0], Path::new("/t/5.strip"));
        assert_eq!(r[1], Path::new("/t/11.strip"));
    }

    #[test]
    fn root_applies_only_when_restricted() {
        let mut m = McpPrefs {
            root: Some(PathBuf::from("/labels")),
            ..McpPrefs::default()
        };
        assert_eq!(m.effective_root(), Ok(None));
        m.restrict_root = true;
        assert_eq!(m.effective_root(), Ok(Some(PathBuf::from("/labels"))));
        // Older preferences without the new keys load with defaults.
        let old: McpPrefs = serde_json::from_str(r#"{"enabled":true,"port":7413}"#).unwrap();
        assert!(!old.restrict_root && old.root.is_none());
    }

    #[test]
    fn restriction_without_folder_is_an_error() {
        let m: McpPrefs = serde_json::from_str(r#"{"restrict_root":true}"#).unwrap();
        assert_eq!(m.root, None);
        assert_eq!(
            m.effective_root(),
            Err("[settings error]: Missing folder for restricted AI file access".to_owned())
        );
    }

    #[test]
    fn outline_shows_without_stored_setting() {
        let p: Prefs = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert!(p.outline.visible);
        let p: Prefs = serde_json::from_str(r#"{"outline":{"visible":false}}"#).unwrap();
        assert_eq!(
            p.outline,
            OutlinePrefs {
                visible: false,
                width: outline::DEFAULT_WIDTH
            }
        );
    }

    #[test]
    fn round_trip() {
        let p = Prefs {
            theme: ThemeChoice::Dark,
            zoom: ZoomMode::Fixed { zoom: 3.0 },
            recent: vec![PathBuf::from("/a.strip")],
            printer: Some("p750w".into()),
            mcp: McpPrefs {
                enabled: true,
                port: 8000,
                allow_print: true,
                restrict_root: true,
                root: Some(PathBuf::from("/labels")),
            },
            outline: OutlinePrefs {
                visible: false,
                width: 250.0,
            },
        };
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Prefs>(&s).unwrap(), p);
    }
}
