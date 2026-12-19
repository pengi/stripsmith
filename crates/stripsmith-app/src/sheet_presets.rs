//! Named label sheet layouts, saved per user in `label_sheets.toml` in the
//! configuration directory.
//!
//! ```toml
//! [preset."A4, 3 x 8"]
//! width = 210.0
//! height = 297.0
//! columns = 3
//! rows = 8
//! gap = { x = 2.5, y = 0.0 }
//! sheet_margins = { left = 4.0, right = 4.0, top = 10.0, bottom = 10.0 }
//! label_margins = { left = 1.0, right = 1.0, top = 1.0, bottom = 1.0 }
//! ```
//!
//! A preset is a copy of a layout: templates store their own layout and
//! never refer to a preset. The file is separate from `config.toml`, whose
//! strict parser rejects unknown sections. GUI and MCP server can run as
//! separate processes, so every function reads the file anew and every
//! change rewrites it from that fresh read.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stripsmith_model::SheetGridLayout;

use crate::error::{AppError, Result};
use crate::state::{config_dir, write_atomic};

/// Presets by name.
pub type SheetPresets = BTreeMap<String, SheetGridLayout>;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetsFile {
    #[serde(default)]
    preset: SheetPresets,
}

/// Returns the path of `label_sheets.toml`.
pub fn presets_path() -> PathBuf {
    config_dir().join("label_sheets.toml")
}

/// Returns `name` trimmed. Fails for an empty name or one with control
/// characters.
pub fn clean_preset_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::Usage("Missing preset name".to_owned()));
    }
    if name.chars().any(char::is_control) {
        return Err(AppError::Usage(
            "Invalid preset name: control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// Reads the presets file at `path`; a missing file gives an empty set.
pub fn list_presets_at(path: &Path) -> Result<SheetPresets> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(SheetPresets::new()),
        Err(e) => return Err(AppError::io(path, e)),
    };
    let invalid = |msg: String| AppError::Config(format!("Invalid `{}`: {msg}", path.display()));
    let file: PresetsFile =
        toml::from_str(&text).map_err(|e| invalid(e.message().trim().to_owned()))?;
    for (name, layout) in &file.preset {
        clean_preset_name(name)
            .ok()
            .filter(|clean| clean == name)
            .ok_or_else(|| invalid(format!("Invalid preset name `{name}`")))?;
        if let Some(problem) = layout.problems().first() {
            return Err(invalid(format!("Preset `{name}`: {problem}")));
        }
    }
    Ok(file.preset)
}

fn write_at(path: &Path, preset: SheetPresets) -> Result<()> {
    let text = toml::to_string_pretty(&PresetsFile { preset })
        .map_err(|e| AppError::Config(format!("Cannot serialize presets: {e}")))?;
    write_atomic(path, text.as_bytes())
}

/// Stores a preset in the file at `path` ([`save_preset`]).
pub fn save_preset_at(
    path: &Path,
    name: &str,
    layout: &SheetGridLayout,
    replace: bool,
) -> Result<String> {
    let name = clean_preset_name(name)?;
    if let Some(problem) = layout.problems().first() {
        return Err(AppError::Usage(format!("Invalid label sheet: {problem}")));
    }
    let mut presets = list_presets_at(path)?;
    if presets.contains_key(&name) && !replace {
        return Err(AppError::Usage(format!(
            "Preset `{name}` exists: replace it or choose another name"
        )));
    }
    presets.insert(name.clone(), *layout);
    write_at(path, presets)?;
    Ok(name)
}

/// Removes a preset from the file at `path` ([`delete_preset`]).
pub fn delete_preset_at(path: &Path, name: &str) -> Result<()> {
    let name = clean_preset_name(name)?;
    let mut presets = list_presets_at(path)?;
    if presets.remove(&name).is_none() {
        return Err(AppError::Usage(format!("Unknown preset `{name}`")));
    }
    write_at(path, presets)
}

/// Reads all presets. A missing file gives an empty set; an invalid file is
/// an error.
pub fn list_presets() -> Result<SheetPresets> {
    list_presets_at(&presets_path())
}

/// Reads the preset `name`; `None` when absent.
pub fn get_preset(name: &str) -> Result<Option<SheetGridLayout>> {
    let name = clean_preset_name(name)?;
    Ok(list_presets()?.get(&name).copied())
}

/// Stores `layout` as `name` and returns the trimmed name. An existing
/// name is an error unless `replace`; an invalid file stays untouched.
pub fn save_preset(name: &str, layout: &SheetGridLayout, replace: bool) -> Result<String> {
    save_preset_at(&presets_path(), name, layout, replace)
}

/// Removes the preset `name`. Unknown names and invalid files are errors.
pub fn delete_preset(name: &str) -> Result<()> {
    delete_preset_at(&presets_path(), name)
}

/// Returns the names of the presets in `presets` that match `layout`
/// ([`SheetGridLayout::matches`]), sorted. Several names hold one layout
/// after a copy under a new name.
pub fn matching_presets<'a>(presets: &'a SheetPresets, layout: &SheetGridLayout) -> Vec<&'a str> {
    presets
        .iter()
        .filter(|(_, p)| p.matches(layout))
        .map(|(name, _)| name.as_str())
        .collect()
}

/// Reads the presets and returns the names of those that match `layout`.
pub fn find_presets(layout: &SheetGridLayout) -> Result<Vec<String>> {
    Ok(matching_presets(&list_presets()?, layout)
        .into_iter()
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use stripsmith_model::{LabelGap, Padding};

    use super::*;

    fn layout(columns: u32) -> SheetGridLayout {
        SheetGridLayout {
            width: 210.0,
            height: 297.0,
            columns: NonZeroU32::new(columns).unwrap(),
            rows: NonZeroU32::new(8).unwrap(),
            gap: LabelGap { x: 2.5, y: 0.0 },
            sheet_margins: Padding::uniform(5.0),
            label_margins: Padding::uniform(1.0),
        }
    }

    fn file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("label_sheets.toml");
        (dir, path)
    }

    #[test]
    fn missing_file_is_empty() {
        let (_d, path) = file();
        assert!(list_presets_at(&path).unwrap().is_empty());
    }

    #[test]
    fn round_trip_replace_and_delete() {
        let (_d, path) = file();
        assert_eq!(
            save_preset_at(&path, "  A4  ", &layout(3), false).unwrap(),
            "A4"
        );
        save_preset_at(&path, "B", &layout(2), false).unwrap();
        let presets = list_presets_at(&path).unwrap();
        assert_eq!(presets.keys().collect::<Vec<_>>(), ["A4", "B"]);
        assert_eq!(presets["A4"], layout(3));
        assert_eq!(matching_presets(&presets, &layout(2)), ["B"]);
        assert!(matching_presets(&presets, &layout(4)).is_empty());

        let err = save_preset_at(&path, "A4", &layout(4), false).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("[usage error]: Preset `A4` exists")
        );
        save_preset_at(&path, "A4", &layout(4), true).unwrap();
        assert_eq!(list_presets_at(&path).unwrap()["A4"], layout(4));

        delete_preset_at(&path, "A4").unwrap();
        assert_eq!(list_presets_at(&path).unwrap().len(), 1);
        assert!(delete_preset_at(&path, "A4").is_err());
    }

    #[test]
    fn equal_layouts_match_every_name() {
        let (_d, path) = file();
        save_preset_at(&path, "Old", &layout(3), false).unwrap();
        save_preset_at(&path, "New", &layout(3), false).unwrap();
        let mut noisy = layout(3);
        noisy.width += 1e-13;
        let presets = list_presets_at(&path).unwrap();
        assert_eq!(matching_presets(&presets, &noisy), ["New", "Old"]);
    }

    #[test]
    fn rejects_bad_names_and_layouts() {
        let (_d, path) = file();
        assert!(save_preset_at(&path, "  ", &layout(3), false).is_err());
        assert!(save_preset_at(&path, "a\nb", &layout(3), false).is_err());
        let mut bad = layout(3);
        bad.gap.x = -1.0;
        assert!(save_preset_at(&path, "bad", &bad, false).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn invalid_file_is_left_untouched() {
        let (_d, path) = file();
        let text = "[preset.A]\nwidth = 210.0\n";
        fs::write(&path, text).unwrap();
        assert!(list_presets_at(&path).is_err());
        assert!(save_preset_at(&path, "B", &layout(3), false).is_err());
        assert!(delete_preset_at(&path, "A").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn invalid_layout_in_file_is_an_error() {
        let (_d, path) = file();
        let mut bad = layout(3);
        bad.label_margins = Padding::uniform(60.0);
        let text = toml::to_string_pretty(&PresetsFile {
            preset: SheetPresets::from([("A".to_owned(), bad)]),
        })
        .unwrap();
        fs::write(&path, text).unwrap();
        let err = list_presets_at(&path).unwrap_err().to_string();
        assert!(err.starts_with("[config error]: Invalid"), "{err}");
    }
}
