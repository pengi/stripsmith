//! Fields panel tests on egui_kittest: the table of fields, selection and
//! detail strip, rename, required checkbox, add and remove, and rows
//! dragged onto the label.

mod common;

use common::*;
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{Key, Modifiers, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::fields::FieldRow;
use stripsmith_model::{Command, ElementKind, Field, WhenMissing};

/// Returns the sample app with the fields `name` (default, used twice),
/// `dept` (required, unused) and `room` (no default, unused).
fn three_fields(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness(theme);
    // Tall enough to show every row without scrolling.
    h.set_size(vec2(1280.0, 1000.0));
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
    assert_eq!(input_value(&h, "Name of `name`"), "name");
    assert_eq!(input_value(&h, "Name of `dept`"), "dept");
    // Nothing selected: the detail strip shows a hint, remove is off.
    assert_eq!(field_row_state(&h), FieldRow::None);
    h.get_by_label("Select a field to edit its default and description");
    assert!(
        h.get_by_label("Remove selected field")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn selected_row_edits_its_details() {
    let mut h = three_fields(ThemePreference::Light);
    field_row(&h, "dept").click();
    h.run();
    assert_eq!(field_row_state(&h), selected("dept"));
    assert!(row_selected(&h, "dept") && !row_selected(&h, "name"));
    let steps = undo_len(&h);
    replace_text(&mut h, "Description", "Cost centre");
    assert_eq!(field(&h, "dept").description, "Cost centre");
    assert_eq!(undo_len(&h), steps + 1);

    // A default applies on Enter; empty removes it.
    h.get_by_label("Required `room`").click();
    h.run();
    h.get_by_label("Required `room`").click();
    h.run();
    assert_eq!(
        field_row_state(&h),
        selected("room"),
        "the checkbox selects the row"
    );
    replace_text(&mut h, "Default of `room`", "Lab");
    assert_eq!(
        field(&h, "room").when_missing,
        WhenMissing::Default("Lab".into())
    );
    h.get_by_role_and_label(Role::TextInput, "Default of `room`")
        .focus();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Delete);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(field(&h, "room").when_missing, WhenMissing::Empty);
}

#[test]
fn name_input_renames_with_prompt_and_keeps_the_row_selected() {
    let mut h = three_fields(ThemePreference::Light);
    edit_field_name(&mut h, "name");
    assert_eq!(
        field_row_state(&h),
        selected("name"),
        "editing selects the row"
    );
    h.get_by_role_and_label(Role::TextInput, "Name of `name`")
        .type_text("person");
    h.run();
    assert_eq!(field(&h, "name").name, "name", "buffered until Enter");
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().editor.inspector.rename.is_some(), "prompt open");
    h.get_by_label("Update placeholders").click();
    h.run();
    assert_eq!(h.state().editor.template().fields[0].name, "person");
    assert_eq!(field_row_state(&h), selected("person"));
    assert!(row_selected(&h, "person"));
    assert_eq!(input_value(&h, "Name of `person`"), "person");

    // A duplicate name is refused and the input returns to the old one.
    edit_field_name(&mut h, "room");
    h.get_by_role_and_label(Role::TextInput, "Name of `room`")
        .type_text("dept");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(h.state().editor.template().fields[2].name, "room");
    assert_eq!(input_value(&h, "Name of `room`"), "room");
}

#[test]
fn escape_cancels_the_name_edit_only() {
    let mut h = three_fields(ThemePreference::Light);
    h.state_mut().editor.selection = vec!["text-1".to_owned()];
    edit_field_name(&mut h, "room");
    h.get_by_role_and_label(Role::TextInput, "Name of `room`")
        .type_text("place");
    h.run();
    assert!(h.state().editor.inspector.has_pending());
    h.key_press(Key::Escape);
    h.run();
    assert!(!h.state().editor.inspector.has_pending());
    assert_eq!(field(&h, "room").name, "room");
    assert_eq!(input_value(&h, "Name of `room`"), "room");
    assert_eq!(field_row_state(&h), selected("room"));
    assert_eq!(h.state().editor.selection, ["text-1"]);
}

/// A click that ends a name edit renames the field and still acts on it.
#[test]
fn click_ending_a_name_edit_acts_on_the_renamed_field() {
    let mut h = three_fields(ThemePreference::Light);
    let retype = |h: &mut Harness<'_, StripsmithApp>, old: &str, new: &str| {
        edit_field_name(h, old);
        h.get_by_role_and_label(Role::TextInput, &format!("Name of `{old}`"))
            .type_text(new);
        h.run();
    };
    retype(&mut h, "room", "place");
    h.get_by_label("Required `room`").click();
    h.run();
    assert_eq!(field(&h, "place").when_missing, WhenMissing::Required);
    assert_eq!(field_row_state(&h), selected("place"));
    h.get_by_label("Required `place`").click();
    h.run();

    // The clicked input takes the typed text under its new id.
    retype(&mut h, "place", "site");
    h.get_by_role_and_label(Role::TextInput, "Default of `place`")
        .click();
    h.run();
    let input = h.get_by_role_and_label(Role::TextInput, "Default of `site`");
    assert!(input.accesskit_node().is_focused());
    input.type_text("Lab");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(
        field(&h, "site").when_missing,
        WhenMissing::Default("Lab".into())
    );

    // Removing a used field drops the rename prompt of its name edit.
    retype(&mut h, "name", "person");
    h.get_by_label("Remove field `name`").click();
    h.run();
    assert!(h.state().editor.template().field("name").is_none());
    assert_eq!(h.state().editor.inspector.rename, None);
}

#[test]
fn default_and_required_exclude_each_other() {
    let mut h = three_fields(ThemePreference::Light);
    let checkbox = |h: &Harness<'_, StripsmithApp>, name: &str| {
        let label = format!("Required `{name}`");
        let node = h.get_by_role_and_label(Role::CheckBox, &label);
        let n = node.accesskit_node();
        (n.is_disabled(), n.toggled() == Some(Toggled::True))
    };
    let default_disabled = |h: &Harness<'_, StripsmithApp>, name: &str| {
        h.get_by_role_and_label(Role::TextInput, &format!("Default of `{name}`"))
            .accesskit_node()
            .is_disabled()
    };
    assert_eq!(checkbox(&h, "name"), (true, false), "default fills values");
    assert_eq!(checkbox(&h, "dept"), (false, true));
    assert_eq!(checkbox(&h, "room"), (false, false));
    // A disabled checkbox says why on hover and still selects the row.
    h.get_by_label("Required `name`").hover();
    h.run();
    h.get_by_label("A field with a default cannot be required");
    h.get_by_label("Required `name`").click();
    h.run();
    assert_eq!(checkbox(&h, "name"), (true, false));
    assert_eq!(field_row_state(&h), selected("name"));
    assert!(!default_disabled(&h, "name"));

    h.get_by_label("Required `room`").click();
    h.run();
    assert_eq!(field(&h, "room").when_missing, WhenMissing::Required);
    assert_eq!(checkbox(&h, "room"), (false, true));
    assert!(default_disabled(&h, "room"));
    h.get_by_role_and_label(Role::TextInput, "Default of `room`")
        .hover();
    h.run();
    h.get_by_label("A required field has no default");

    h.get_by_label("Required `dept`").click();
    h.run();
    assert_eq!(field(&h, "dept").when_missing, WhenMissing::Empty);
    assert!(!default_disabled(&h, "dept"));
}

#[test]
fn description_shows_as_a_note_below_its_row() {
    let mut h = three_fields(ThemePreference::Light);
    let text = "Building and room number as printed on the door sign";
    assert!(h.state_mut().editor.apply(vec![Command::UpdateField {
        name: "dept".into(),
        properties: serde_json::from_value(json!({"description": text})).unwrap(),
    }]));
    h.run();
    let row = |n: &str| field_row(&h, n).rect();
    let input = |n: &str| {
        h.get_by_role_and_label(Role::TextInput, &format!("Name of `{n}`"))
            .rect()
    };
    let checkbox = |n: &str| h.get_by_label(&format!("Required `{n}`")).rect();
    let note = h.get_by_label(text).rect();
    assert!(row("dept").contains_rect(note), "{note:?}");
    assert!(note.top() >= input("dept").bottom());
    assert_eq!(note.left(), input("dept").left());
    assert!(row("dept").height() > row("room").height());
    for n in ["dept", "room"] {
        assert_eq!(input(n).x_range(), input("name").x_range());
        assert_eq!(checkbox(n).x_range(), checkbox("name").x_range());
        assert_eq!(
            input(n).top() - row(n).top(),
            input("name").top() - row("name").top()
        );
    }
    h.get_by_label(text).click();
    h.run();
    assert_eq!(field_row_state(&h), selected("dept"));
}

#[test]
fn data_header_names_required_fields_in_words() {
    let mut h = three_fields(ThemePreference::Light);
    let header = |text: &str| h.get_by_role_and_label(Role::Label, text).rect();
    assert_eq!(header("dept required").top(), header("room").top());
    assert!(h.query_by_label("dept *").is_none());
    let tooltip = |h: &mut Harness<'_, StripsmithApp>, column: &str, text: &str| {
        h.get_by_role_and_label(Role::Label, column).hover();
        h.run();
        h.query_by_label(text).is_some()
    };
    assert!(tooltip(&mut h, "dept required", "Required, no default"));
    let hover = "Name printed on the label and encoded in the QR code\nDefault: Ada Lovelace";
    assert!(tooltip(&mut h, "name", hover));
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
    let from = field_handle(&h, "dept");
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

#[test]
fn drag_inside_the_name_input_selects_text() {
    let mut h = three_fields(ThemePreference::Light);
    let before = h.state().editor.template().walk().count();
    let from = h
        .get_by_role_and_label(Role::TextInput, "Name of `dept`")
        .rect()
        .left_center()
        + vec2(10.0, 0.0);
    let to = screen_of(&h, 2.0, 1.0);
    drag(&mut h, from, to - from);
    assert_eq!(h.state().editor.template().walk().count(), before);
}

/// The insert menu of a text shows each field's description after its
/// placeholder and inserts the placeholder only.
#[test]
fn insert_menu_shows_descriptions() {
    let mut h = three_fields(ThemePreference::Light);
    let long = "Room number on the door sign, with the floor first, then the wing and the number";
    for (name, text) in [("dept", "Department code"), ("room", long)] {
        assert!(h.state_mut().editor.apply(vec![Command::UpdateField {
                name: name.into(),
                properties: json!({"description": text, "when_missing": "empty"})
                    .as_object()
                    .unwrap()
                    .clone(),
            }]));
    }
    h.state_mut().editor.selection = vec!["text-1".into()];
    h.run();
    h.get_by_label_contains("Insert field").click();
    h.run();
    let width = |h: &Harness<'_, StripsmithApp>, label: &str| {
        h.get_by_role_and_label(Role::Button, label).rect().width()
    };
    // Entries are as wide as the widest, which the long description caps.
    let widest = width(&h, &format!("{{{{ room }}}}  {long}"));
    assert!(widest <= 321.0, "{widest}");
    h.snapshot("insert_field_menu_light");
    // The note in the Fields panel has the same text.
    assert_eq!(h.query_all_by_label(long).count(), 1);
    h.get_by_role_and_label(Role::Button, &format!("{{{{ room }}}}  {long}"))
        .hover();
    // The tooltip appears after a delay without pointer movement.
    h.run_steps(60);
    assert_eq!(h.query_all_by_label(long).count(), 2, "full text on hover");
    h.get_by_role_and_label(Role::Button, "{{ dept }}  Department code")
        .click();
    h.run();
    let t = h.state().editor.template();
    let ElementKind::Text(text) = t.element("text-1").unwrap().kind() else {
        panic!("expected text");
    };
    assert!(text.content.ends_with("{{ dept }}"), "{}", text.content);
}

fn snapshot(theme: ThemePreference, name: &str) {
    let mut h = harness(theme);
    let editor = &mut h.state_mut().editor;
    let add = |field: Field| Command::AddField { field, index: None };
    assert!(editor.apply(vec![
        add(Field::new("dept")),
        add(Field {
            when_missing: WhenMissing::Empty,
            ..Field::new("room")
        }),
    ]));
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
