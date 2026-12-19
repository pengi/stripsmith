//! Panel tests on egui_kittest: font selector, tape selector, data panel
//! with batch preview, and live drags over embedded fonts.

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{self, Modifiers, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_app::Row;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::data_panel::DataDialog;
use stripsmith_gui::panels::PanelKind;
use stripsmith_gui::products::ProductsState;
use stripsmith_gui::state::lock_ws;
use stripsmith_gui::toasts::Level;
use stripsmith_model::{
    Cassette, Color, Command, ElementKind, EnforceMaterial, Field, FontRef, Material, MaterialType,
    TapeChoices, TapeProduct, builtin_products,
};

/// Directory of the bundled UI fonts; tests use Inter as a second family.
fn ui_fonts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts")
}

fn text_font(h: &Harness<'_, StripsmithApp>) -> FontRef {
    match h
        .state()
        .editor
        .template()
        .element("text-1")
        .unwrap()
        .kind()
    {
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
    reveal(h, "Font family");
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
        h.state().editor.toasts.errors().is_empty(),
        "{:?}",
        h.state().editor.toasts.errors()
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
            MaterialType::Laminated,
            Color::Yellow,
            Color::Black,
        ),
        TapeProduct::new(
            "TEST-36",
            36.0,
            MaterialType::Laminated,
            Color::White,
            Color::Black,
        ),
    ])
}

/// Returns the name of a colour pair as the selector shows it.
fn pair(text: &Color, tape: &Color) -> String {
    let cap = |c: &Color| {
        let s = c.to_string();
        let mut chars = s.chars();
        match chars.next() {
            Some(f) => f.to_uppercase().chain(chars).collect::<String>(),
            None => s,
        }
    };
    format!("{} on {}", cap(text), cap(tape))
}

fn pick_product(h: &mut Harness<'_, StripsmithApp>, code: &str) {
    h.get_by_label("Tape product").click();
    h.run();
    h.get_by_label(code).click();
    h.run();
}

#[test]
fn product_pick_sets_tape_and_scales_with_layout() {
    let mut h = harness(ThemePreference::Light);
    h.state_mut().editor.products = products();
    h.run();
    let bounds = bounds_of(&h, "text-1");

    // "Scale layout" is on by default: the layout follows the 9 mm tape.
    pick_product(&mut h, "TEST-9");
    let picked = tape(&h);
    assert_eq!(picked.size, 9.0);
    assert_eq!(picked.material.color, Color::Yellow);
    assert!(bounds_of(&h, "text-1").height < bounds.height, "scaled");
    assert_eq!(undo_len(&h), 1);
    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(tape(&h).size, 12.0);
    assert_eq!(bounds_of(&h, "text-1"), bounds);

    h.get_by_label("Scale layout").click();
    h.run();
    pick_product(&mut h, "TEST-9");
    assert_eq!(tape(&h).size, 9.0);
    assert_eq!(bounds_of(&h, "text-1"), bounds, "set tape only");

    // The P750W prints no 36 mm tape: shown, but not selectable.
    let steps = undo_len(&h);
    pick_product(&mut h, "TEST-36");
    assert_eq!(tape(&h).size, 9.0);
    assert_eq!(undo_len(&h), steps);
    assert!(
        h.state().editor.toasts.errors().is_empty(),
        "{:?}",
        h.state().editor.toasts.errors()
    );
}

fn tape(h: &Harness<'_, StripsmithApp>) -> Cassette {
    tape_of(h).cassette()
}

fn cassette(size: f64, r#type: MaterialType, color: Color, text_color: Color) -> Cassette {
    Cassette {
        size,
        material: Material {
            r#type,
            color,
            text_color,
        },
    }
}

/// Returns the tape selector's dropdown `label`; "Tape colour" also names
/// a checkbox.
fn dropdown<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_all_by_label(label)
        .find(|n| n.accesskit_node().role() == Role::ComboBox)
        .unwrap_or_else(|| panic!("dropdown {label}"))
}

/// Returns the text a selector button or the product row shows.
fn shown(h: &Harness<'_, StripsmithApp>, label: &str) -> String {
    h.get_all_by_label(label)
        .find(|n| matches!(n.accesskit_node().role(), Role::ComboBox | Role::Button))
        .unwrap_or_else(|| panic!("selector {label}"))
        .accesskit_node()
        .value()
        .unwrap_or_default()
        .to_owned()
}

/// Opens the dropdown `button` and picks the row `row`.
fn choose(h: &mut Harness<'_, StripsmithApp>, button: &str, row: &str) {
    dropdown(h, button).click();
    h.run();
    h.get_by_label(row).click();
    h.run();
}

#[test]
fn type_change_takes_closest_width_and_offered_colours() {
    let mut h = harness(ThemePreference::Light);
    assert_eq!(
        (shown(&h, "Tape type"), shown(&h, "Tape width")),
        ("Laminated".into(), "12 mm".into())
    );
    assert_eq!(shown(&h, "Tape colour"), "White");
    assert_eq!(shown(&h, "Tape product"), "TZe-231");

    dropdown(&h, "Tape colour").click();
    h.run();
    h.get_by_label("Search colours").type_text("black yellow");
    h.run();
    h.get_by_label("Black on Yellow").click();
    h.run();
    let lam = |w, tape| cassette(w, MaterialType::Laminated, tape, Color::Black);
    assert_eq!(tape(&h), lam(12.0, Color::Yellow));
    assert_eq!(shown(&h, "Tape product"), "TZe-631");

    // Flexible ID offers black on yellow at 12 mm: the colours stay.
    choose(&mut h, "Tape type", "Flexible ID");
    assert_eq!(
        tape(&h),
        cassette(12.0, MaterialType::FlexibleId, Color::Yellow, Color::Black)
    );
    assert_eq!(shown(&h, "Tape type"), "Flex ID");
    assert_eq!(shown(&h, "Tape product"), "TZe-FX631");

    // Heat-shrink 2:1: the closest tube width, black on white only.
    choose(&mut h, "Tape type", "Heat-shrink 2:1");
    assert_eq!(
        tape(&h),
        cassette(11.7, MaterialType::HeatShrink, Color::White, Color::Black)
    );
    assert_eq!(shown(&h, "Tape width"), "11.7 mm");
    // Each pick is one undo step; the selector closes after it.
    assert_eq!(undo_len(&h), 3);
    assert!(h.query_by_label("Laminated").is_none(), "type list closed");
    assert!(
        h.state().editor.toasts.errors().is_empty(),
        "{:?}",
        h.state().editor.toasts.errors()
    );

    // The width list holds the tube widths of the catalogue only.
    dropdown(&h, "Tape width").click();
    h.run();
    let all = builtin_products();
    let choices = TapeChoices::new(&all, None, "x");
    for w in choices.widths(&tape(&h)) {
        assert!(w.in_catalogue);
        h.get_by_label(&format!("{} mm", w.width_mm));
    }
    assert!(h.query_by_label("12 mm").is_none());
}

#[test]
fn colour_list_holds_colours_of_type_and_width() {
    let mut h = harness(ThemePreference::Light);
    let all = builtin_products();
    let choices = TapeChoices::new(&all, None, "x");
    let pairs = |spec: &Cassette| -> Vec<String> {
        choices
            .colours(spec)
            .iter()
            .map(|c| pair(&c.text_color, &c.tape_color))
            .collect()
    };

    // Fabric at 12 mm: one pair, no search field.
    choose(&mut h, "Tape type", "Fabric");
    let fabric = tape(&h);
    assert_eq!(fabric.material.r#type, MaterialType::Fabric);
    dropdown(&h, "Tape colour").click();
    h.run();
    assert!(h.query_by_label("Search colours").is_none());
    let offered = pairs(&fabric);
    assert_eq!(offered, ["Blue on White"]);
    h.get_by_label("Blue on White");
    h.get_by_label_contains("1 colour for Fabric 12 mm");
    assert!(h.query_by_label("Black on White").is_none());
    dropdown(&h, "Tape colour").click();
    h.run();

    // Laminated 12 mm: a long list with a search field over the pairs.
    choose(&mut h, "Tape type", "Laminated");
    let lam = tape(&h);
    let offered = pairs(&lam);
    assert!(offered.len() >= 8, "{offered:?}");
    let search = |h: &mut Harness<'_, StripsmithApp>, text: &str| {
        // Opening the list clears the search text.
        dropdown(h, "Tape colour").click();
        h.run();
        h.get_by_label("Search colours").type_text(text);
        h.run();
    };
    let close = |h: &mut Harness<'_, StripsmithApp>| {
        dropdown(h, "Tape colour").click();
        h.run();
    };
    search(&mut h, "");
    h.get_by_label_contains(&format!("{} colours for Laminated 12 mm", offered.len()));
    close(&mut h);
    for name in &offered {
        search(&mut h, name);
        h.get_by_label(name);
        close(&mut h);
    }
    // A pair of another type or width, whose words no listed row holds.
    let rows: Vec<String> = choices
        .colours(&lam)
        .iter()
        .map(|c| {
            format!(
                "{} {}",
                pair(&c.text_color, &c.tape_color),
                c.codes.join(", ")
            )
            .to_lowercase()
        })
        .collect();
    let elsewhere = all
        .iter()
        .map(|p| pair(&p.text_color, &p.tape_color))
        .find(|name| {
            rows.iter().all(|row| {
                !name
                    .to_lowercase()
                    .split_whitespace()
                    .all(|w| row.contains(w))
            })
        })
        .expect("a pair missing at 12 mm laminated");
    search(&mut h, &elsewhere);
    assert!(h.query_by_label(&elsewhere).is_none(), "{elsewhere}");
    h.get_by_label("No match");
}

#[test]
fn product_row_opens_full_search() {
    let mut h = harness(ThemePreference::Light);
    h.get_by_label("Tape product").click();
    h.run();
    h.get_by_label("Search tapes").type_text("12 yellow fx");
    h.run();
    assert!(
        h.query_by_label("TZe-631").is_none(),
        "words narrow the list"
    );
    h.get_by_label("TZe-FX631").click();
    h.run();
    assert_eq!(
        tape(&h),
        cassette(12.0, MaterialType::FlexibleId, Color::Yellow, Color::Black)
    );
    assert_eq!(
        [
            shown(&h, "Tape type"),
            shown(&h, "Tape width"),
            shown(&h, "Tape colour")
        ],
        ["Flex ID", "12 mm", "Yellow"]
    );
    assert!(h.query_by_label("Search tapes").is_none(), "search closed");
    assert_eq!(undo_len(&h), 1);
}

#[test]
fn custom_colours_show_colour_combos() {
    let mut h = harness(ThemePreference::Light);
    let combo = |h: &Harness<'_, StripsmithApp>| h.query_by_label("Custom text colour").is_some();
    assert!(!combo(&h));
    choose(&mut h, "Tape colour", "Custom colours…");
    assert!(combo(&h));
    h.get_by_label("Custom tape colour");

    h.get_by_label("Custom text colour").click();
    h.run();
    h.get_by_label("Green").click();
    h.run();
    let t = tape(&h);
    assert_eq!(
        (t.material.text_color, t.material.color),
        (Color::Green, Color::White)
    );
    assert_eq!(shown(&h, "Tape product"), "Custom tape");

    // Off the catalogue the combos stay, even with the toggle off.
    choose(&mut h, "Tape colour", "Custom colours…");
    assert!(combo(&h));
    choose(&mut h, "Tape colour", "Black on White");
    assert!(!combo(&h));
    assert_eq!(shown(&h, "Tape product"), "TZe-231");
}

#[test]
fn tape_from_printer_needs_printer_integration() {
    let h = harness(ThemePreference::Light);
    let button = h.get_by_role_and_label(Role::Button, "Tape from printer");
    assert!(button.accesskit_node().is_disabled());
    assert_eq!(
        button.accesskit_node().description().as_deref(),
        Some("Printer integration off")
    );
}

/// Returns the checkbox `label` of the inspector.
fn checkbox<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_by_role_and_label(Role::CheckBox, label)
}

fn requirements(h: &Harness<'_, StripsmithApp>) -> EnforceMaterial {
    h.state().editor.template().media.enforce().material
}

#[test]
fn resolution_section_without_printer_warnings() {
    let h = harness(ThemePreference::Light);
    h.get_by_label("RESOLUTION");
    h.get_by_role_and_label(Role::ComboBox, "Resolution");
    // "Scale layout" stays with the tape.
    h.get_by_label("Scale layout");
    for label in ["Tape warning", "Resolution warning"] {
        assert!(
            h.query_by_label(label).is_none(),
            "{label} without printers"
        );
    }
}

#[test]
fn tape_colour_checkbox_sets_both_colour_fields() {
    let mut h = harness(ThemePreference::Light);
    assert!(h.query_by_label("Media").is_none());
    assert!(h.query_by_label("Text colour").is_none());
    checkbox(&h, "Tape type").scroll_to_me();
    h.run();
    checkbox(&h, "Tape type").click();
    h.run();
    assert!(!requirements(&h).r#type);
    assert_eq!(undo_len(&h), 1);

    checkbox(&h, "Tape colour").scroll_to_me();
    h.run();
    checkbox(&h, "Tape colour").click();
    h.run();
    let r = requirements(&h);
    assert!(!r.color && !r.text_color);
    assert_eq!(undo_len(&h), 2, "both fields in one step");

    // A file or MCP may enforce only one colour: neither state shows, and
    // a click enforces both.
    assert!(h.state_mut().editor.apply(vec![Command::UpdateMedia {
        properties: json!({ "enforce": { "material": { "color": true } } })
            .as_object()
            .unwrap()
            .clone(),
    }]));
    h.run();
    assert_eq!(
        checkbox(&h, "Tape colour").accesskit_node().toggled(),
        Some(Toggled::Mixed)
    );
    checkbox(&h, "Tape colour").click();
    h.run();
    let r = requirements(&h);
    assert!(r.color && r.text_color);
    assert!(!r.r#type, "type untouched");
    assert_eq!(
        checkbox(&h, "Tape colour").accesskit_node().toggled(),
        Some(Toggled::True)
    );
}

fn snapshot_selector(theme: ThemePreference, name: &str) {
    let mut h = harness(theme);
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_tape_selector_light() {
    snapshot_selector(ThemePreference::Light, "tape_selector_light");
}

#[test]
fn snapshot_tape_selector_dark() {
    snapshot_selector(ThemePreference::Dark, "tape_selector_dark");
}

#[test]
fn snapshot_tape_selector_colours_light() {
    let mut h = harness(ThemePreference::Light);
    dropdown(&h, "Tape colour").click();
    h.run();
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, "tape_selector_colours_light");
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
    assert!(
        editor.toasts.errors().is_empty(),
        "{:?}",
        editor.toasts.errors()
    );
    assert_eq!(editor.rows().count(), 3);
    assert_eq!(editor.data.ignored, ["unused"]);
    assert_eq!(editor.rows().shown(), 0);
    let first: Row =
        serde_json::from_value(json!({"name": "Grace Hopper", "dept": "Navy"})).unwrap();
    assert_eq!(editor.preview.data(), Some(&first));

    // The empty required cell of row 3 is flagged.
    assert_eq!(editor.missing_values(), [(2, "dept".to_owned())]);
    h.get_by_label_contains("1 missing value");

    h.get_by_role_and_label(Role::Button, "Row 2").click();
    h.run();
    let editor = &h.state().editor;
    assert_eq!(editor.rows().shown(), 1);
    let second: Row =
        serde_json::from_value(json!({"name": "Alan Turing", "dept": "Bletchley"})).unwrap();
    assert_eq!(editor.preview.data(), Some(&second), "canvas renders row 2");
    assert_eq!(editor.preview.error(), None);

    // Row 3 takes the default name and lacks `dept`: it renders, its length
    // cell names the field.
    h.get_by_label("Preview of row 3").click();
    h.run();
    let editor = &h.state().editor;
    assert_eq!(editor.rows().shown(), 2);
    assert_eq!(editor.preview.error(), None);
    assert!(editor.bounds("text-1").is_some());
    assert_eq!(
        editor.row_length(2),
        Some(&Err(
            "[render error]: Missing value for required field `dept`".to_owned()
        ))
    );
    assert_eq!(editor.length_range().unwrap().2, 2, "rows with a length");
    // Rows are session data: the template stays unchanged.
    assert_eq!(undo_len(&h), 1);
}

/// Returns the sample app with the field `name` of its text and QR code
/// required, and two rows; row 2, shown on the canvas, lacks the value.
fn missing_name(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness(theme);
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![Command::UpdateField {
        name: "name".into(),
        properties: serde_json::from_value(json!({"when_missing": "required"})).unwrap(),
    }]));
    let row = |v| serde_json::from_value(v).unwrap();
    editor.set_rows(vec![row(json!({"name": "Grace Hopper"})), row(json!({}))]);
    editor.show_row(1);
    // Thumbnails render a few per frame.
    for _ in 0..4 {
        h.run();
    }
    h
}

/// A row that lacks a required value shows its label: no error text, and
/// the elements stay selectable and editable.
#[test]
fn canvas_shows_label_with_missing_value() {
    const ERROR: &str = "[render error]: Missing value for required field `name`";
    let mut h = missing_name(ThemePreference::Light);
    let editor = &h.state().editor;
    assert_eq!(editor.rows().shown(), 1);
    assert_eq!(editor.preview.error(), None);
    assert!(h.query_by_label_contains("Missing value for").is_none());
    assert!(
        h.query_by_label_contains("Cannot render").is_none(),
        "thumbnails show the label"
    );
    h.get_by_label("Preview of row 2");
    h.get_by_label_contains("1 missing value");
    h.get_by_label_contains("2 issues");
    let editor = &h.state().editor;
    assert!(matches!(editor.row_length(0), Some(Ok(_))));
    assert_eq!(editor.row_length(1), Some(&Err(ERROR.to_owned())));
    assert_eq!(editor.length_range().unwrap().2, 1);

    let before = position_of(&h, "text-1");
    let center = center_of(&h, "text-1");
    click(&mut h, center, Modifiers::NONE);
    assert!(h.state().editor.is_selected("text-1"));
    drag(&mut h, center, vec2(30.0, 0.0));
    h.run();
    assert!(position_of(&h, "text-1").x > before.x);
    assert_eq!(h.state().editor.preview.error(), None);

    // The value completes the label.
    h.state_mut().editor.set_rows(vec![
        serde_json::from_value(json!({"name": "Ada"})).unwrap(),
    ]);
    for _ in 0..4 {
        h.run();
    }
    assert!(h.query_by_label_contains("missing value").is_none());
    assert!(matches!(h.state().editor.row_length(0), Some(Ok(_))));
}

fn snapshot_missing_value(theme: ThemePreference, name: &str) {
    let mut h = missing_name(theme);
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_missing_value_light() {
    snapshot_missing_value(ThemePreference::Light, "missing_value_light");
}

#[test]
fn snapshot_missing_value_dark() {
    snapshot_missing_value(ThemePreference::Dark, "missing_value_dark");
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
    assert_eq!(h.state().editor.rows().count(), 4);
    assert_eq!(h.state().editor.rows().shown(), 1, "inserted after row 1");
    h.get_by_label("Remove row").click();
    h.run();
    assert_eq!(h.state().editor.rows().count(), 3);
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

/// Returns the cell that holds `value` in the row labelled `row` of the
/// data table.
fn cell<'a>(
    h: &'a Harness<'_, StripsmithApp>,
    row: &'a str,
    value: &'a str,
) -> egui_kittest::Node<'a> {
    h.get_all_by_role_and_label(Role::TextInput, row)
        .find(|n| n.accesskit_node().value().unwrap_or_default() == value)
        .unwrap_or_else(|| panic!("cell `{value}` of `{row}`"))
}

#[test]
fn typed_cells_reach_the_workspace() {
    let mut h = three_rows();
    let dirty = h.state().editor.is_dirty();
    let revision = h.state().editor.info().revision;
    cell(&h, "Row 2", "Bletchley").click();
    h.run();
    assert_eq!(h.state().editor.rows().shown(), 1, "focus shows the row");
    h.key_press(egui::Key::End);
    for c in [" ", "P", "a", "r", "k"] {
        h.event(egui::Event::Text(c.to_owned()));
        h.step();
    }
    h.run();
    assert!(cell(&h, "Row 2", "Bletchley Park").is_focused());
    let editor = &h.state().editor;
    {
        let ws = editor.ws();
        let rows = ws.rows(&editor.doc).unwrap();
        assert_eq!(rows.rows()[1]["dept"], "Bletchley Park");
        assert_eq!((rows.count(), rows.shown()), (3, 1));
    }
    assert_eq!(editor.preview.data().unwrap()["dept"], "Bletchley Park");
    assert_eq!(editor.is_dirty(), dirty);
    assert_eq!(editor.info().revision, revision);

    // Another client adds a row while the cell has the keyboard.
    let workspace = editor.workspace.clone();
    let doc = editor.doc.clone();
    lock_ws(&workspace)
        .edit_rows(&doc, |r| {
            r.append(vec![
                serde_json::from_value(json!({"name": "Ada"})).unwrap(),
            ]);
            Ok(())
        })
        .unwrap();
    h.event(egui::Event::Text("!".to_owned()));
    h.run();
    assert!(cell(&h, "Row 2", "Bletchley Park!").is_focused());
    assert_eq!(h.state().editor.rows().count(), 4);
}

/// Rows another client sets show in the panel, on the canvas and in the
/// lengths without user input.
#[test]
fn outside_row_changes_show_in_the_window() {
    let mut h = three_rows();
    let workspace = h.state().editor.workspace.clone();
    let doc = h.state().editor.doc.clone();
    let before: Vec<_> = (0..2)
        .map(|i| h.state().editor.row_length(i).cloned())
        .collect();
    assert!(
        before.iter().all(|l| matches!(l, Some(Ok(_)))),
        "{before:?}"
    );
    lock_ws(&workspace)
        .edit_rows(&doc, |r| {
            r.replace(vec![
                serde_json::from_value(json!({"name": "Tomtenissen", "dept": "Nordpolen"}))
                    .unwrap(),
                serde_json::from_value(json!({"name": "Lussekatten Lisa", "dept": "Köket"}))
                    .unwrap(),
            ]);
            r.show(1)
        })
        .unwrap();
    h.run();
    h.get_by_label("2 rows");
    cell(&h, "Row 1", "Tomtenissen");
    cell(&h, "Row 2", "Lussekatten Lisa");
    assert!(h.query_by_label("Preview of row 3").is_none());
    let editor = &h.state().editor;
    assert_eq!(editor.preview.data().unwrap()["name"], "Lussekatten Lisa");
    assert!(editor.data.ignored.is_empty(), "not from the loaded file");
    assert!((0..2).all(|i| matches!(editor.row_length(i), Some(Ok(_)))));

    // A rename by another client moves the column's values.
    lock_ws(&workspace)
        .apply(
            &doc,
            vec![Command::UpdateField {
                name: "dept".into(),
                properties: serde_json::from_value(json!({"name": "team"})).unwrap(),
            }],
        )
        .unwrap();
    h.run();
    assert_eq!(h.state().editor.rows().rows()[1]["team"], "Köket");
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
    assert_eq!(editor.rows().rows()[0]["team"], "Navy");
    assert!(!editor.rows().rows()[0].contains_key("dept"));
    editor.undo();
    assert_eq!(editor.rows().rows()[1]["dept"], "Bletchley");
    assert!(!editor.rows().rows()[1].contains_key("team"));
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
    assert_eq!(
        h.state().editor.toasts.texts(Level::Ok),
        ["Embedded: DejaVuSans-Bold.ttf"]
    );
    h.run();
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

/// Returns the minimum and maximum of the template's spin button `label`.
fn spin_range(h: &Harness<'_, StripsmithApp>, label: &str) -> (Option<f64>, Option<f64>) {
    let node = h
        .get_all_by_label(label)
        .find(|n| n.accesskit_node().role() == Role::SpinButton)
        .expect("spin button");
    let n = node.accesskit_node();
    (n.min_numeric_value(), n.max_numeric_value())
}

/// The length fields stop at the limits validation applies: 999.91 mm on
/// 180 dpi printers, 4.38 mm at the shortest.
#[test]
fn length_fields_take_validation_limits() {
    let mut h = harness(ThemePreference::Light);
    assert!(
        h.state_mut()
            .editor
            .apply(vec![set_resolution(180), set_length(60.0)])
    );
    h.run();
    show_panel(&mut h, PanelKind::Label);
    assert_eq!(spin_range(&h, "Length"), (Some(4.38), Some(999.91)));
    assert!(h.state_mut().editor.apply(vec![Command::UpdateMedia {
        properties: json!({ "length": { "mode": "auto", "min": 0.0 } })
            .as_object()
            .unwrap()
            .clone(),
    }]));
    h.run();
    assert_eq!(spin_range(&h, "Minimum"), (Some(0.0), Some(999.91)));
}

/// A selected value too long for its combo box ends with an ellipsis and
/// shows in full on hover; the combo keeps its width.
#[test]
fn long_combo_value_keeps_the_width() {
    let mut h = harness(ThemePreference::Light);
    assert!(h.state_mut().editor.apply(vec![Command::UpdateElement {
        id: "text-1".to_owned(),
        properties: json!({ "font": { "family": "DejaVu Sans", "weight": 950 } })
            .as_object()
            .unwrap()
            .clone(),
    }]));
    h.state_mut().editor.selection = vec!["text-1".to_owned()];
    h.run();
    let weight = h
        .get_all_by_label("Weight")
        .find(|n| n.accesskit_node().role() == Role::ComboBox)
        .expect("weight combo");
    let node = weight.accesskit_node();
    assert_eq!(node.value().as_deref(), Some("Weight 950 (missing)"));
    assert_eq!(node.description().as_deref(), Some("Weight 950 (missing)"));
    let width = weight.rect().width();
    assert!((width - 112.0).abs() < 0.5, "{width}");
}

/// Counts the family rows the open selector shows.
fn visible_family_rows(h: &Harness<'_, StripsmithApp>) -> usize {
    ["sans-serif", "serif", "monospace", "DejaVu Sans", "Inter"]
        .iter()
        .filter(|name| h.query_by_label(name).is_some())
        .count()
}

#[test]
fn font_list_grows_back_when_the_search_is_cleared() {
    let mut h = harness_fonts(
        Some(crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip")),
        ThemePreference::Light,
        vec![ui_fonts_dir()],
    );
    open_font_selector(&mut h);
    let full = visible_family_rows(&h);
    assert_eq!(full, 5, "all rows fit the list");

    h.get_by_label_contains("Search fonts").type_text("inter");
    h.run();
    assert_eq!(visible_family_rows(&h), 1);

    for _ in 0.."inter".len() {
        h.key_press(egui::Key::Backspace);
    }
    h.run();
    assert_eq!(visible_family_rows(&h), full, "list grows back");
}
