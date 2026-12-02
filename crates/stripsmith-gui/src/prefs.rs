//! UI preferences kept across sessions through eframe persistence: theme,
//! zoom mode and recently used files.

use std::path::{Path, PathBuf};

use eframe::egui::ThemePreference;
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: ThemeChoice,
    pub zoom: ZoomMode,
    /// Most recent first, at most [`MAX_RECENT`].
    pub recent: Vec<PathBuf>,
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
    fn round_trip() {
        let p = Prefs {
            theme: ThemeChoice::Dark,
            zoom: ZoomMode::Fixed { zoom: 3.0 },
            recent: vec![PathBuf::from("/a.strip")],
        };
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Prefs>(&s).unwrap(), p);
    }
}
