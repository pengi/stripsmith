//! Panel tests on egui_kittest: font selector, tape product picker, data
//! panel with batch preview, and live drags over embedded fonts.

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{self, Modifiers, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use stripsmith_app::Row;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::data_panel::DataDialog;
use stripsmith_gui::products::ProductsState;
use stripsmith_model::{Color, Command, ElementKind, Field, FontRef, MediaKind, TapeProduct};

/// Directory of the bundled UI fonts; tests use Inter as a second family.
fn ui_fonts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts")
}

fn text_font(h: &Harness<'_, StripsmithApp>) -> FontRef {
    match &h.state().editor.template().element("text-1").unwrap().kind {
        ElementKind::Text(t) => t.font.clone(),
        _ => panic!("text-1 is text"),
    }
}

/// Returns a fresh directory below the system temp directory.
fn temp_dir(name: &str) -> PathBuf {
    // Tests run in parallel and several share a name; the counter keeps one
    // test from removing another's files.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("stripsmith-gui-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_font_selector(h: &mut Harness<'_, StripsmithApp>) {
    let pos = center_of(h, "text-1");
    click(h, pos, Modifiers::NONE);
    h.get_by_label("Font family").click();
    h.run();
}

#[test]
fn font_selection_is_one_undo_step() {
    let mut h = harness_fonts(
        Some(crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip")),
        ThemePreference::Light,
        vec![ui_fonts_dir()],
    );
    let before = text_font(&h);
    assert_eq!((before.family.as_str(), before.weight), ("sans-serif", 700));
    open_font_selector(&mut h);
    // Generic families on top, then the installed ones.
    h.get_by_label("sans-serif");
    h.get_by_label("DejaVu Sans");
    h.get_by_label_contains("Search fonts").type_text("int");
    h.run();
    assert!(h.query_by_label("DejaVu Sans").is_none(), "filtered out");
    h.get_by_label("Inter").click();
    h.run();

    let after = text_font(&h);
    // Inter has Regular and SemiBold: Bold maps to the nearest real face.
    assert_eq!(
        after,
        FontRef {
            family: "Inter".into(),
            weight: 600,
            italic: false
        }
    );
    assert_eq!(undo_len(&h), 1, "one undo step");
    assert!(
        h.query_by_label_contains("Search fonts").is_none(),
        "selector closed"
    );
    assert!(
        h.state().editor.errors.is_empty(),
        "{:?}",
        h.state().editor.errors
    );

    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(text_font(&h), before);
}

#[test]
fn snapshot_font_selector_light() {
    let mut h = harness(ThemePreference::Light);
    open_font_selector(&mut h);
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, "font_selector_light");
}

#[test]
fn snapshot_font_selector_dark() {
    let mut h = harness(ThemePreference::Dark);
    open_font_selector(&mut h);
    h.get_by_label_contains("Search fonts").type_text("sans");
    h.run();
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, "font_selector_dark");
}

fn products() -> ProductsState {
    ProductsState::with_products(vec![
        TapeProduct::new(
            "TEST-9",
            9.0,
            MediaKind::Laminated,
            Color::Yellow,
            Color::Black,
        ),
        TapeProduct::new(
            "TEST-36",
            36.0,
            MediaKind::Laminated,
            Color::White,
            Color::Black,
        ),
    ])
}

fn pick_product(h: &mut Harness<'_, StripsmithApp>, code: &str) {
    h.get_by_label_contains("Choose product").click();
    h.run();
    h.get_by_label(code).click();
    h.run();
}

#[test]
fn product_pick_sets_tape_and_scales_with_layout() {
    let mut h = harness(ThemePreference::Light);
    h.state_mut().editor.products = products();
    h.run();
    let frame = frame_of(&h, "text-1");

    // "Scale layout" is on by default: the layout follows the 9 mm tape.
    pick_product(&mut h, "TEST-9");
    let tape = h.state().editor.template().tape.clone();
    assert_eq!(tape.width_mm, 9.0);
    assert_eq!(tape.tape_color, Color::Yellow);
    assert!(frame_of(&h, "text-1").h < frame.h, "scaled");
    assert_eq!(undo_len(&h), 1);
    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(h.state().editor.template().tape.width_mm, 12.0);
    assert_eq!(frame_of(&h, "text-1"), frame);

    h.get_by_label("Scale layout").click();
    h.run();
    pick_product(&mut h, "TEST-9");
    assert_eq!(h.state().editor.template().tape.width_mm, 9.0);
    assert_eq!(frame_of(&h, "text-1"), frame, "set tape only");

    // The P750W prints no 36 mm tape: shown, but not selectable.
    let steps = undo_len(&h);
    pick_product(&mut h, "TEST-36");
    assert_eq!(h.state().editor.template().tape.width_mm, 9.0);
    assert_eq!(undo_len(&h), steps);
    assert!(
        h.state().editor.errors.is_empty(),
        "{:?}",
        h.state().editor.errors
    );
}

#[test]
fn snapshot_product_picker_dark() {
    let mut h = harness(ThemePreference::Dark);
    h.state_mut().editor.products = products();
    h.run();
    h.get_by_label_contains("Choose product").click();
    h.run();
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, "product_picker_dark");
}

/// Returns the sample app with a required field `dept` without default
/// and three rows loaded from CSV; row 3 lacks `dept`.
fn three_rows() -> Harness<'static, StripsmithApp> {
    let mut h = harness(ThemePreference::Dark);
    let dir = temp_dir("rows");
    let csv = dir.join("rows.csv");
    std::fs::write(
        &csv,
        "name,dept,unused\nGrace Hopper,Navy,x\nAlan Turing,Bletchley,y\n,,z\n",
    )
    .unwrap();
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![Command::AddField {
        field: Field::new("dept"),
        index: None,
    }]));
    editor.data.picker = Box::new(move |d| (d == DataDialog::Load).then(|| csv.clone()));
    h.run();
    h.get_by_label_contains("Load data").click();
    h.run();
    h
}

#[test]
fn data_panel_imports_rows_and_previews_selection() {
    let mut h = three_rows();
    let editor = &h.state().editor;
    assert!(editor.errors.is_empty(), "{:?}", editor.errors);
    assert_eq!(editor.data.rows.len(), 3);
    assert_eq!(editor.data.ignored, ["unused"]);
    assert_eq!(editor.data.selected, 0);
    let first: Row =
        serde_json::from_value(json!({"name": "Grace Hopper", "dept": "Navy"})).unwrap();
    assert_eq!(editor.preview.data, first);

    // The empty required cell of row 3 is flagged.
    let t = editor.template().clone();
    assert_eq!(editor.data.missing(&t), [(2, "dept".to_owned())]);
    h.get_by_label_contains("1 missing value");

    h.get_by_role_and_label(Role::Button, "Row 2").click();
    h.run();
    let editor = &h.state().editor;
    assert_eq!(editor.data.selected, 1);
    let second: Row =
        serde_json::from_value(json!({"name": "Alan Turing", "dept": "Bletchley"})).unwrap();
    assert_eq!(editor.preview.data, second, "canvas renders row 2");
    assert_eq!(editor.preview.error, None);

    // Row 3 binds the default name and fails on `dept`.
    h.get_by_label("Preview of row 3").click();
    h.run();
    let editor = &h.state().editor;
    assert_eq!(editor.data.selected, 2);
    let err = editor.preview.error.clone().unwrap_or_default();
    assert!(err.contains("dept"), "{err}");
    // Rows are session data: the template stays unchanged.
    assert_eq!(undo_len(&h), 1);
}

#[test]
fn data_panel_edits_and_saves_csv() {
    let mut h = three_rows();
    let out = temp_dir("save").join("out.csv");
    let target = out.clone();
    h.state_mut().editor.data.picker =
        Box::new(move |d| (d == DataDialog::Save).then(|| target.clone()));
    h.get_by_label("Add row").click();
    h.run();
    assert_eq!(h.state().editor.data.rows.len(), 4);
    assert_eq!(h.state().editor.data.selected, 1, "inserted after row 1");
    h.get_by_label("Remove row").click();
    h.run();
    assert_eq!(h.state().editor.data.rows.len(), 3);
    h.get_by_label_contains("Save data").click();
    h.run();
    let text = std::fs::read_to_string(&out).unwrap();
    // Empty cells stay empty; reading the file applies the field default
    // like the canvas does.
    assert_eq!(
        text,
        "name,dept\nGrace Hopper,Navy\nAlan Turing,Bletchley\n,\n"
    );
    let rows = stripsmith_app::read_rows(&out).unwrap();
    assert!(!rows[2].contains_key("name"));
}

#[test]
fn field_rename_renames_data_column() {
    let mut h = three_rows();
    let rename = |from: &str, to: &str| Command::UpdateField {
        name: from.into(),
        properties: serde_json::from_value(json!({"name": to})).unwrap(),
    };
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![rename("dept", "team")]));
    assert_eq!(editor.data.rows[0]["team"], "Navy");
    assert!(!editor.data.rows[0].contains_key("dept"));
    editor.undo();
    assert_eq!(editor.data.rows[1]["dept"], "Bletchley");
    assert!(!editor.data.rows[1].contains_key("team"));
}

#[test]
fn snapshot_data_panel_dark() {
    let mut h = three_rows();
    h.get_by_role_and_label(Role::Button, "Row 2").click();
    // Thumbnails render a few per frame.
    for _ in 0..4 {
        h.run();
    }
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, "data_panel_dark");
}

#[test]
fn live_drag_renders_embedded_fonts_without_changing_document() {
    let mut h = harness(ThemePreference::Light);
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![Command::UpdateElement {
        id: "text-1".into(),
        properties: serde_json::from_value(json!({"font": {"family": "DejaVu Sans"}})).unwrap(),
    }]));
    stripsmith_gui::fonts::embed(editor);
    let outcome = h.state().editor.fonts.last_embed.clone().unwrap();
    assert_eq!(outcome.embedded, ["DejaVuSans-Bold.ttf"]);
    h.run();
    // The live gate compares the measured preview render time with
    // LIVE_LIMIT_MS; debug builds under parallel test load land on either
    // side of it, so pin the measurement. The frame above renders the
    // current revision first, so no later refresh overwrites the pin.
    h.state_mut().editor.preview.render_ms = Some(0.0);
    let revision = h.state().editor.info().revision;
    let start = center_of(&h, "text-1");
    h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    for i in 1..=4 {
        h.hover_at(start + vec2(-10.0 * i as f32, 0.0));
        h.run();
    }
    let editor = &h.state().editor;
    assert!(editor.canvas.is_dragging());
    assert!(editor.live.is_showing(), "live render with embedded fonts");
    assert_eq!(
        editor.info().revision,
        revision,
        "document unchanged mid-drag"
    );
    h.drop_at(start + vec2(-40.0, 0.0));
    h.run();
    assert!(!h.state().editor.live.is_showing());
    assert_eq!(undo_len(&h), 2);
}
