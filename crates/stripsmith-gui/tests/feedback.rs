//! Feedback between the editor and other workspace clients (editor
//! document switch, published selection, labelled undo steps) and issue
//! feedback: issue list, inline issues, QR sizing controls.

mod common;

use common::*;
use eframe::egui::{self, ThemePreference};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_app::{ApplyOptions, FactsKind, Row};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::state::lock_ws;
use stripsmith_model::{
    BarcodeProps, Command, ElementKind, Field, ModuleSize, QrProps, Size, SizeRule, Symbology,
    Template,
};

/// Returns the accesskit node of the combo box labelled `label`.
fn combo<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_all_by_label(label)
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::ComboBox)
        .unwrap_or_else(|| panic!("combo box {label}"))
}

fn add(h: &mut Harness<'_, StripsmithApp>, kind: ElementKind, b: [f64; 4], id: &str) {
    let mut cmd = add_element(kind, b);
    if let Command::AddElement { id: new, .. } = &mut cmd {
        *new = Some(id.to_owned());
    }
    assert!(h.state_mut().editor.apply(vec![cmd]));
    h.run();
}

fn select(h: &mut Harness<'_, StripsmithApp>, id: &str) {
    h.state_mut().editor.selection = vec![id.to_owned()];
    h.run();
}

fn qr_of<'a>(t: &'a Template, id: &str) -> &'a QrProps {
    match t.element(id).unwrap().kind() {
        ElementKind::Qr(q) => q,
        k => panic!("{}", k.type_name()),
    }
}

/// Returns the fixed module size of QR code `id`, `None` when it fits the
/// box.
fn module_dots(t: &Template, id: &str) -> Option<u8> {
    match qr_of(t, id).module_size {
        ModuleSize::Fixed(d) => Some(d),
        ModuleSize::FitBox => None,
    }
}

/// Adds an EAN-13 barcode `ean` with 8 digits, which EAN-13 refuses.
fn invalid_ean(h: &mut Harness<'_, StripsmithApp>) {
    let kind = ElementKind::Barcode(BarcodeProps {
        data: "12345678".to_owned(),
        symbology: Symbology::Ean13,
        ..BarcodeProps::default()
    });
    add(h, kind, [20.0, 1.0, 25.0, 8.0], "ean");
}

#[test]
fn ai_switch_shows_new_document_with_its_data_rows() {
    let mut h = harness(ThemePreference::Light);
    select(&mut h, "qr-1");
    let rows = vec![
        [("name".to_owned(), json!("Ada"))].into_iter().collect(),
        [("name".to_owned(), json!("Bob"))].into_iter().collect(),
    ];
    h.state_mut().editor.set_rows(rows);
    let old = h.state().editor.doc.clone();
    let ws = h.state().editor.workspace.clone();
    let path = crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip");
    let dir = tempfile::tempdir().unwrap();
    // An AI client opens a file and moves it into the window.
    let new = {
        let mut ws = lock_ws(&ws);
        let id = ws.new_document(9.0, 180, "Other").unwrap();
        ws.apply(
            &id,
            vec![Command::AddField {
                field: Field::new("item"),
                index: None,
            }],
        )
        .unwrap();
        ws.save(&id, Some(&dir.path().join("other.strip"))).unwrap();
        ws.edit_rows(&id, |r| r.set_cell(0, "item", "Salt"))
            .unwrap();
        ws.show_in_editor(&id).unwrap();
        id
    };
    h.run();
    let app = h.state();
    assert_eq!(app.editor.doc, new);
    assert_ne!(app.editor.doc, old);
    assert_eq!(app.editor.template().name, "Other");
    assert!(app.editor.selection.is_empty());
    assert_eq!(app.editor.rows().count(), 1, "rows of the new document");
    assert_eq!(app.editor.rows().shown_row()["item"], "Salt");
    assert_eq!(app.editor.preview.data().unwrap()["item"], "Salt");
    assert!(app.title().starts_with("other.strip"), "{}", app.title());
    assert!(lock_ws(&ws).document(&old).is_err(), "old document closed");

    // A saved document's path reaches the recent list and the title.
    let opened = {
        let mut ws = lock_ws(&ws);
        let id = ws.open(&path).unwrap();
        ws.show_in_editor(&id).unwrap();
        id
    };
    h.run();
    assert_eq!(h.state().editor.doc, opened);
    assert_eq!(h.state().editor.rows().rows(), [Row::new()]);
    assert_eq!(h.state().files.recent.first(), Some(&path));
    assert!(h.state().title().starts_with("sample.strip"));
}

#[test]
fn ai_switch_is_refused_with_unsaved_changes() {
    let mut h = harness(ThemePreference::Light);
    let cmd = Command::RemoveElement {
        id: "rect-1".to_owned(),
    };
    h.state_mut().editor.apply(vec![cmd]);
    h.run();
    assert!(h.state().editor.is_dirty());
    let doc = h.state().editor.doc.clone();
    let ws = h.state().editor.workspace.clone();
    let err = {
        let mut ws = lock_ws(&ws);
        let id = ws.new_document(9.0, 180, "Other").unwrap();
        ws.show_in_editor(&id).unwrap_err()
    };
    assert!(err.to_string().contains("unsaved changes"), "{err}");
    h.run();
    assert_eq!(h.state().editor.doc, doc);
}

#[test]
fn selection_is_published_to_workspace() {
    let mut h = harness(ThemePreference::Light);
    let ws = h.state().editor.workspace.clone();
    let at = center_of(&h, "qr-1");
    click(&mut h, at, egui::Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["qr-1"]);
    assert_eq!(lock_ws(&ws).editor_selection(), ["qr-1"]);
    h.state_mut().editor.selection.clear();
    h.run();
    assert!(lock_ws(&ws).editor_selection().is_empty());
}

#[test]
fn undo_tooltip_names_labelled_step() {
    let mut h = harness(ThemePreference::Light);
    h.get_by_label("Undo (Ctrl+Z)");
    let (ws, doc) = (
        h.state().editor.workspace.clone(),
        h.state().editor.doc.clone(),
    );
    let cmd = Command::RemoveElement {
        id: "rect-1".to_owned(),
    };
    let options = ApplyOptions {
        label: Some("AI: remove frame".to_owned()),
        ..ApplyOptions::default()
    };
    lock_ws(&ws).apply_with(&doc, vec![cmd], options).unwrap();
    h.run();
    h.get_by_label("Undo AI: remove frame (Ctrl+Z)").click();
    h.run();
    assert!(h.state().editor.template().element("rect-1").is_some());
    h.get_by_label("Redo AI: remove frame (Ctrl+Shift+Z)");
    h.get_by_label("Undo (Ctrl+Z)");
}

#[test]
fn issue_list_row_selects_element() {
    let mut h = harness(ThemePreference::Light);
    invalid_ean(&mut h);
    assert!(h.state().editor.selection.is_empty());
    let issues = h.state().editor.preview.issues();
    assert!(
        issues
            .iter()
            .any(|i| i.element_id.as_deref() == Some("ean")),
        "{issues:?}"
    );
    h.get_by_label_contains("1 issue").click();
    h.run();
    h.get_by_label_contains("Invalid EAN-13 data").click();
    h.run();
    assert_eq!(h.state().editor.selection, ["ean"]);
}

#[test]
fn invalid_ean_shows_message_and_hint_in_inspector() {
    let mut h = harness(ThemePreference::Light);
    invalid_ean(&mut h);
    select(&mut h, "ean");
    h.get_by_label_contains("Invalid EAN-13 data `12345678`");
    h.get_by_label_contains(Symbology::Ean13.format_hint());
    // Valid data: the message goes, the minimum width shows.
    let cmd = Command::UpdateElement {
        id: "ean".to_owned(),
        properties: json!({"data": "400638133393"}).as_object().unwrap().clone(),
    };
    h.state_mut().editor.apply(vec![cmd]);
    h.run();
    assert!(
        h.query_by_label_contains("Invalid EAN-13 data").is_none(),
        "message gone"
    );
    h.get_by_label_contains("Needs at least 15.9 mm; 31.9 mm for 2-dot bars");
}

#[test]
fn qr_quiet_zone_and_module_size_are_one_step_each() {
    let mut h = harness(ThemePreference::Light);
    select(&mut h, "qr-1");
    let steps = undo_len(&h);
    reveal(&mut h, "Quiet zone");
    combo(&h, "Quiet zone").click();
    h.run();
    h.get_by_label("Narrow (2)").click();
    h.run();
    assert_eq!(qr_of(h.state().editor.template(), "qr-1").quiet_zone, 2);
    assert_eq!(undo_len(&h), steps + 1);

    // The QR section has no module size; the Content row sets it.
    assert!(h.query_by_label("Module size").is_none());
    assert!(h.query_by_label_contains("Fit frame to code").is_none());
    let fitted = qr_facts(&h).module_dots as u8;
    h.get_by_label_contains(&format!("Fits at {fitted} dot"));
    choose(&mut h, "Content mode", "Fixed");
    assert_eq!(
        module_dots(h.state().editor.template(), "qr-1"),
        Some(fitted)
    );
    assert_eq!(undo_len(&h), steps + 2);

    combo(&h, "Module size").click();
    h.run();
    h.get_by_label("1 dot (0.14 mm)");
    h.get_by_label("8 dots (1.13 mm)");
    // Sizes from 3 dots exceed the printable height of 12 mm tape.
    let (pick, text) = if fitted == 1 {
        (2, "2 dots (0.28 mm)")
    } else {
        (1, "1 dot (0.14 mm)")
    };
    h.get_by_label(text).click();
    h.run();
    assert_eq!(module_dots(h.state().editor.template(), "qr-1"), Some(pick));
    assert_eq!(undo_len(&h), steps + 3);

    choose(&mut h, "Content mode", "Fit box");
    assert_eq!(module_dots(h.state().editor.template(), "qr-1"), None);
    assert_eq!(undo_len(&h), steps + 4);
}

/// Fixed module sizes whose code exceeds the printable height are
/// disabled with the size on hover; the current size stays selectable.
#[test]
fn qr_module_sizes_beyond_printable_height_are_disabled() {
    let mut h = harness(ThemePreference::Light);
    let cmd = Command::UpdateElement {
        id: "qr-1".to_owned(),
        properties: json!({"module_size": 5}).as_object().unwrap().clone(),
    };
    assert!(h.state_mut().editor.apply(vec![cmd]));
    select(&mut h, "qr-1");
    // 21 modules and a quiet zone of 4 on each side: 29 modules; 12 mm
    // tape prints 70 dots at 180 dpi, so 2 dots (58) fit and 3 (87) not.
    let code = qr_facts(&h);
    assert_eq!(code.modules + 2 * code.quiet_zone, 29);
    assert!(!option_disabled(&mut h, "Module size", "2 dots (0.28 mm)"));
    assert!(option_disabled(&mut h, "Module size", "3 dots (0.42 mm)"));
    assert!(option_disabled(&mut h, "Module size", "8 dots (1.13 mm)"));
    assert!(!option_disabled(&mut h, "Module size", "5 dots (0.71 mm)"));
    combo(&h, "Module size").click();
    h.run();
    let three = h.get_by_label("3 dots (0.42 mm)");
    assert_eq!(
        three.accesskit_node().description().as_deref(),
        Some("Needs 12.28 mm, printable height 9.87 mm")
    );
}

#[test]
fn qr_other_quiet_zone_shows_module_count() {
    let mut h = harness(ThemePreference::Light);
    let cmd = Command::UpdateElement {
        id: "qr-1".to_owned(),
        properties: json!({"quiet_zone": 3}).as_object().unwrap().clone(),
    };
    h.state_mut().editor.apply(vec![cmd]);
    select(&mut h, "qr-1");
    reveal(&mut h, "Quiet zone");
    combo(&h, "Quiet zone").click();
    h.run();
    h.get_by_label("3 modules");
    h.get_by_label("Narrow (2)");
}

fn qr_facts(h: &Harness<'_, StripsmithApp>) -> stripsmith_app::QrFacts {
    match h
        .state()
        .editor
        .preview
        .facts_of("qr-1")
        .map(|f| f.kind.clone())
    {
        Some(FactsKind::Qr(f)) => f,
        other => panic!("{other:?}"),
    }
}

/// Hug content on a fit-box QR code switches Content to Fixed at the
/// fitted module size and hugs in one step; Fit box while hugging fixes
/// the shown size in one step.
#[test]
fn hug_on_fit_box_qr_fixes_module_size_in_one_step() {
    let mut h = harness(ThemePreference::Light);
    select(&mut h, "qr-1");
    let before = bounds_of(&h, "qr-1");
    let code = qr_facts(&h);
    assert!(code.module_dots > 0, "{code:?}");
    assert!(module_dots(h.state().editor.template(), "qr-1").is_none());
    let steps = undo_len(&h);

    for axis in ["Width", "Height"] {
        choose(&mut h, &format!("{axis} mode"), "Hug content");
    }
    let t = h.state().editor.template();
    assert_eq!(module_dots(t, "qr-1"), Some(code.module_dots as u8));
    let s = t.element("qr-1").unwrap().size();
    assert_eq!(s, Size::both(SizeRule::hug()));
    assert_eq!(undo_len(&h), steps + 2);
    // The code keeps its size and the box follows it.
    assert_eq!(qr_facts(&h).size_mm, code.size_mm);
    let hugged = h.state().editor.bounds("qr-1").unwrap();
    assert!(
        (hugged.width - code.size_mm).abs() < 0.2,
        "{hugged:?} {code:?}"
    );

    choose(&mut h, "Content mode", "Fit box");
    assert_eq!(module_dots(h.state().editor.template(), "qr-1"), None);
    let fixed = bounds_of(&h, "qr-1");
    assert!(
        (fixed.width - hugged.width).abs() < 0.01,
        "{fixed:?} {hugged:?}"
    );
    assert!(
        (fixed.height - hugged.height).abs() < 0.01,
        "{fixed:?} {hugged:?}"
    );
    assert_eq!(undo_len(&h), steps + 3);

    for _ in 0..3 {
        h.state_mut().editor.undo();
    }
    h.run();
    assert_eq!(bounds_of(&h, "qr-1"), before);
    assert!(module_dots(h.state().editor.template(), "qr-1").is_none());
    let s = h.state().editor.template().element("qr-1").unwrap().size();
    assert_eq!(s, Size::<SizeRule>::fixed(9.0, 9.0));
}

#[test]
fn error_outline_and_tooltip_on_canvas() {
    let mut h = harness(ThemePreference::Light);
    invalid_ean(&mut h);
    assert!(h.state().editor.preview.has_error("ean"));
    assert!(!h.state().editor.preview.has_error("qr-1"));
    let at = center_of(&h, "ean");
    h.hover_at(at);
    // Tooltips show after a delay.
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        h.step();
    }
    h.get_by_label_contains("Invalid EAN-13 data");
}
