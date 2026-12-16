//! Fields panel tests on egui_kittest: the table of fields, selection and
//! detail strip, inline rename, required toggle, add and remove, and rows
//! dragged onto the label.

mod common;

use common::*;
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{Key, Modifiers, ThemePreference};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::fields::FieldRow;
use stripsmith_model::{Command, ElementKind, Field, WhenMissing};

/// Returns the sample app with the fields `name` (default, used twice),
/// `dept` (required, unused) and `room` (no default, unused).
fn three_fields(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness(theme);
    let add = |field: Field| Command::AddField { field, index: None };
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![
        add(Field::new("dept")),
        add(Field {
            when_missing: WhenMissing::Empty,
            ..Field::new("room")
        }),
    ]));
    h.run();
    h
}

fn field_row_state(h: &Harness<'_, StripsmithApp>) -> FieldRow {
    h.state().editor.inspector.field_row.clone()
}

fn selected(name: &str) -> FieldRow {
    FieldRow::Selected(name.to_owned())
}

fn field(h: &Harness<'_, StripsmithApp>, name: &str) -> Field {
    h.state()
        .editor
        .template()
        .field(name)
        .cloned()
        .unwrap_or_else(|| panic!("field {name}"))
}

/// Returns whether the row of field `name` shows as selected.
fn row_selected(h: &Harness<'_, StripsmithApp>, name: &str) -> bool {
    field_row(h, name).accesskit_node().toggled() == Some(Toggled::True)
}

/// Returns the value of the text input labelled `label`.
fn input_value(h: &Harness<'_, StripsmithApp>, label: &str) -> String {
    h.get_by_role_and_label(Role::TextInput, label)
        .accesskit_node()
        .value()
        .unwrap_or_default()
}

/// Replaces the text of the input labelled `label` and presses Enter.
fn replace_text(h: &mut Harness<'_, StripsmithApp>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::TextInput, label).focus();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    h.get_by_role_and_label(Role::TextInput, label)
        .type_text(text);
    h.run();
    h.key_press(Key::Enter);
    h.run();
}

#[test]
fn table_shows_a_row_per_field_in_template_order() {
    let h = three_fields(ThemePreference::Light);
    let tops: Vec<f32> = ["name", "dept", "room"]
        .iter()
        .map(|n| field_row(&h, n).rect().top())
        .collect();
    assert!(tops.is_sorted() && tops[0] < tops[1], "{tops:?}");
    let uses = |n: &str| field_row(&h, n).accesskit_node().description();
    assert_eq!(uses("name").as_deref(), Some("2 elements"));
    assert_eq!(uses("dept").as_deref(), Some("unused"));
    assert_eq!(input_value(&h, "Default of `name`"), "Ada Lovelace");
    assert_eq!(input_value(&h, "Default of `room`"), "");
    // Nothing selected: the detail strip shows a hint, remove is off.
    assert_eq!(field_row_state(&h), FieldRow::None);
    h.get_by_label("Select a field to edit its label and description");
    assert!(
        h.get_by_label("Remove selected field")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn selected_row_edits_label_and_description() {
    let mut h = three_fields(ThemePreference::Light);
    field_row(&h, "dept").click();
    h.run();
    assert_eq!(field_row_state(&h), selected("dept"));
    assert!(row_selected(&h, "dept") && !row_selected(&h, "name"));
    let steps = undo_len(&h);
    replace_text(&mut h, "Label", "Department");
    replace_text(&mut h, "Description", "Cost centre");
    let dept = field(&h, "dept");
    assert_eq!(
        (dept.label.as_str(), dept.description.as_str()),
        ("Department", "Cost centre")
    );
    assert_eq!(undo_len(&h), steps + 2, "one step per input");

    // A default typed into the table applies on Enter; empty removes it.
    replace_text(&mut h, "Default of `room`", "Lab");
    assert_eq!(
        field(&h, "room").when_missing,
        WhenMissing::Default("Lab".into())
    );
    assert_eq!(
        field_row_state(&h),
        selected("room"),
        "editing selects the row"
    );
}

#[test]
fn double_click_renames_with_prompt_and_keeps_the_row_selected() {
    let mut h = three_fields(ThemePreference::Light);
    double_click_field(&mut h, "name");
    assert_eq!(field_row_state(&h), FieldRow::Renaming("name".into()));
    // The name is selected: typing replaces it.
    h.get_by_role_and_label(Role::TextInput, "Field name")
        .type_text("person");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().editor.inspector.rename.is_some(), "prompt open");
    h.get_by_label("Update placeholders").click();
    h.run();
    assert_eq!(h.state().editor.template().fields[0].name, "person");
    assert_eq!(field_row_state(&h), selected("person"));
    assert!(row_selected(&h, "person"));

    // Esc cancels: the name stays, nothing is buffered.
    double_click_field(&mut h, "room");
    h.get_by_role_and_label(Role::TextInput, "Field name")
        .type_text("place");
    h.run();
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().editor.inspector.has_pending());
    assert_eq!(field(&h, "room").name, "room");
    assert_eq!(field_row_state(&h), selected("room"));
}

#[test]
fn required_toggle_is_off_with_a_default() {
    let mut h = three_fields(ThemePreference::Light);
    let toggle = |h: &Harness<'_, StripsmithApp>, name: &str| {
        let label = format!("Required `{name}`");
        let node = h.get_by_label(&label);
        let n = node.accesskit_node();
        (n.is_disabled(), n.toggled() == Some(Toggled::True))
    };
    assert_eq!(toggle(&h, "name"), (true, false), "default fills values");
    assert_eq!(toggle(&h, "dept"), (false, true));
    assert_eq!(toggle(&h, "room"), (false, false));
    h.get_by_label("Required `room`").click();
    h.run();
    assert_eq!(field(&h, "room").when_missing, WhenMissing::Required);
    assert_eq!(toggle(&h, "room"), (false, true));
    h.get_by_label("Required `dept`").click();
    h.run();
    assert_eq!(field(&h, "dept").when_missing, WhenMissing::Empty);
}

#[test]
fn add_selects_and_remove_clears_the_selection() {
    let mut h = three_fields(ThemePreference::Light);
    h.get_by_label("Add field").click();
    h.run();
    let names: Vec<String> = h
        .state()
        .editor
        .template()
        .fields
        .iter()
        .map(|f| f.name.clone())
        .collect();
    assert_eq!(names, ["name", "dept", "room", "field_1"]);
    assert_eq!(field_row_state(&h), selected("field_1"));
    assert!(row_selected(&h, "field_1"));

    field_row(&h, "dept").click();
    h.run();
    h.get_by_label("Remove field `dept`").click();
    h.run();
    assert!(h.state().editor.template().field("dept").is_none());
    assert_eq!(field_row_state(&h), FieldRow::None);
    assert!(
        h.get_by_label("Remove selected field")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn row_dragged_onto_the_label_adds_a_bound_text() {
    let mut h = three_fields(ThemePreference::Light);
    let steps = undo_len(&h);
    let before = h.state().editor.template().walk().count();
    let from = field_row(&h, "dept").rect().center();
    let to = screen_of(&h, 2.0, 1.0);
    drag(&mut h, from, to - from);
    assert_eq!(undo_len(&h), steps + 1, "one undo step");
    let t = h.state().editor.template();
    assert_eq!(t.walk().count(), before + 1);
    let [id] = h.state().editor.selection.as_slice() else {
        panic!("one new element selected");
    };
    match t.element(id).unwrap().kind() {
        ElementKind::Text(text) => assert_eq!(text.content, "{{ dept }}"),
        _ => panic!("text expected"),
    }
    assert_eq!(
        field_row_state(&h),
        selected("dept"),
        "dragging selects the row"
    );
}

fn snapshot(theme: ThemePreference, name: &str) {
    let mut h = harness(theme);
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![Command::AddField {
        field: Field {
            label: "Department".into(),
            ..Field::new("dept")
        },
        index: None,
    }]));
    editor.inspector.field_row = FieldRow::Selected("name".into());
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_fields_panel_light() {
    snapshot(ThemePreference::Light, "fields_panel_light");
}

#[test]
fn snapshot_fields_panel_dark() {
    snapshot(ThemePreference::Dark, "fields_panel_dark");
}
