//! Label sheet presets in the Media panel: the dropdown, the save dialog
//! with its replace confirmation, the delete confirmation. The presets
//! file lives in a temporary directory.

mod common;

use std::num::NonZeroU32;
use std::path::PathBuf;

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use stripsmith_app::{list_presets_at, save_preset_at};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::panels::PanelKind;
use stripsmith_model::{Command, LabelGap, LabelSheetMedia, Media, Padding, SheetGridLayout};

fn layout(columns: u32) -> SheetGridLayout {
    SheetGridLayout {
        width: 210.0,
        height: 297.0,
        columns: NonZeroU32::new(columns).unwrap(),
        rows: NonZeroU32::new(8).unwrap(),
        gap: LabelGap { x: 2.0, y: 0.0 },
        sheet_margins: Padding::uniform(5.0),
        label_margins: Padding::uniform(1.0),
    }
}

fn sheet_of(h: &Harness<'_, StripsmithApp>) -> LabelSheetMedia {
    h.state()
        .editor
        .template()
        .media
        .as_label_sheet()
        .cloned()
        .expect("label sheet media")
}

/// Returns a harness on an A4 label sheet with the presets in a new
/// temporary directory.
fn start() -> (tempfile::TempDir, PathBuf, Harness<'static, StripsmithApp>) {
    start_with(&[])
}

/// Like [`start`] with `presets` in the file before the app reads it.
fn start_with(
    presets: &[(&str, SheetGridLayout)],
) -> (tempfile::TempDir, PathBuf, Harness<'static, StripsmithApp>) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("label_sheets.toml");
    for (name, layout) in presets {
        save_preset_at(&file, name, layout, false).unwrap();
    }
    let mut h = harness_presets(file.clone());
    show_panel(&mut h, PanelKind::Media);
    h.get_by_label("Label sheet").click();
    h.run();
    (dir, file, h)
}

/// Returns the text the preset dropdown shows.
fn shown(h: &Harness<'_, StripsmithApp>) -> String {
    h.get_by_role_and_label(Role::ComboBox, "Label sheet preset")
        .accesskit_node()
        .value()
        .expect("combo box value")
        .to_owned()
}

/// Returns the layout of the sheet the Label sheet button creates.
fn sheet_layout_of_new_sheet() -> SheetGridLayout {
    let (_dir, _file, h) = start();
    sheet_of(&h).layout()
}

fn click(h: &mut Harness<'_, StripsmithApp>, label: &str) {
    reveal(h, label);
    h.get_by_label(label).click();
    h.run();
}

fn type_name(h: &mut Harness<'_, StripsmithApp>, name: &str) {
    h.get_by_label("Name").focus();
    h.run();
    h.get_by_label("Name").type_text(name);
    h.run();
}

fn undo(h: &mut Harness<'_, StripsmithApp>) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
}

/// Saving stores the layout under the trimmed name; the dropdown shows it
/// for an equal layout and "Custom" after a change; choosing a preset is
/// one undo step and keeps resolution and output.
#[test]
fn save_apply_and_undo() {
    let (_dir, file, mut h) = start();
    assert!(h.query_by_label("PRESET").is_some());
    let mut sheet = sheet_of(&h);
    sheet.paper.resolution = 600;
    assert!(h.state_mut().editor.apply(vec![Command::SetMedia {
        media: Media::LabelSheet(sheet.with_layout(&layout(3))),
    }]));
    h.run();

    click(&mut h, "Save as preset…");
    type_name(&mut h, "  Avery  ");
    click(&mut h, "Save");
    assert_eq!(list_presets_at(&file).unwrap()["Avery"], layout(3));
    assert!(h.query_by_label("Save label sheet preset").is_none());

    // Equal layout: the name; another layout: "Custom".
    assert_eq!(shown(&h), "Avery");
    h.state_mut().editor.apply(vec![Command::UpdateMedia {
        properties: serde_json::json!({ "columns": 2 })
            .as_object()
            .unwrap()
            .clone(),
    }]);
    h.run();
    assert_eq!(shown(&h), "Custom");

    let before = undo_len(&h);
    choose(
        &mut h,
        "Label sheet preset",
        "Avery  (A4, 3 × 8, 65.33 × 35.88 mm)",
    );
    assert_eq!(sheet_of(&h).layout(), layout(3));
    assert_eq!(sheet_of(&h).paper.resolution, 600);
    assert_eq!(undo_len(&h), before + 1);
    undo(&mut h);
    assert_eq!(sheet_of(&h).columns.get(), 2);
}

/// An existing name asks for confirmation; "Replace" overwrites it.
#[test]
fn replace_needs_confirmation() {
    let (_dir, file, mut h) = start_with(&[("Avery", layout(2))]);
    click(&mut h, "Save as preset…");
    type_name(&mut h, "Avery");
    click(&mut h, "Save");
    assert_eq!(list_presets_at(&file).unwrap()["Avery"], layout(2));
    h.get_by_label_contains("exists");
    click(&mut h, "Replace");
    assert_ne!(list_presets_at(&file).unwrap()["Avery"], layout(2));
}

/// Deleting asks first, removes the preset and leaves the template as it
/// is.
#[test]
fn delete_needs_confirmation() {
    let current = sheet_layout_of_new_sheet();
    let (_dir, file, mut h) = start_with(&[("Mine", current)]);
    click(&mut h, "Delete preset");
    h.get_by_label_contains("Templates keep their layout");
    click(&mut h, "Cancel");
    assert_eq!(list_presets_at(&file).unwrap().len(), 1);
    click(&mut h, "Delete preset");
    click(&mut h, "Delete");
    assert!(list_presets_at(&file).unwrap().is_empty());
    assert_eq!(sheet_of(&h).layout(), current);
}

/// Dialog and dropdown of the section.
#[test]
fn save_dialog_snapshot() {
    let (_dir, _file, mut h) = start_with(&[("Avery 3 x 8", layout(3)), ("Cards", layout(2))]);
    click(&mut h, "Save as preset…");
    snapshot(&mut h, "sheet_preset_save_dialog");
}

/// A copy under a new name leaves two presets with the layout: the
/// dropdown shows both, "Delete preset" asks which, and nothing is
/// chosen beforehand.
#[test]
fn rename_by_copy_deletes_the_chosen_name() {
    let (_dir, file, mut h) = start_with(&[("Old", layout(3)), ("New", layout(3))]);
    let sheet = sheet_of(&h).with_layout(&layout(3));
    assert!(h.state_mut().editor.apply(vec![Command::SetMedia {
        media: Media::LabelSheet(sheet),
    }]));
    h.run();
    assert_eq!(shown(&h), "New, Old");
    click(&mut h, "Delete preset");
    assert!(h.get_by_label("Delete").accesskit_node().is_disabled());
    click(&mut h, "Old");
    click(&mut h, "Delete");
    let left = list_presets_at(&file).unwrap();
    assert_eq!(left.keys().collect::<Vec<_>>(), ["New"]);
}
