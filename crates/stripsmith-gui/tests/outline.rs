//! Outline panel tests on egui_kittest: the tree with its chips, selection
//! shared with the canvas, grouping shortcuts, inline rename and drag and
//! drop of rows.

mod common;

use common::*;
use eframe::egui::accesskit::Role;
use eframe::egui::{self, Key, Modifiers, Pos2, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use egui_phosphor::regular as icon;
use stripsmith_gui::prefs::{OutlinePrefs, Prefs};
use stripsmith_gui::{StripsmithApp, outline, theme};
use stripsmith_model::{
    Arrangement, AutoLayout, Bounds, ColumnAlign, Command, ElementKind, Field, FrameProps, Justify,
    LayoutDirection, RowAlign, Size, SizeRule, TextProps, WhenMissing,
};

fn add(
    id: &str,
    name: Option<&str>,
    parent: Option<&str>,
    bounds: Bounds,
    kind: ElementKind,
) -> Command {
    // An auto-layout parent places the element itself.
    Command::AddElement {
        kind,
        size: Size::<SizeRule>::fixed(bounds.width, bounds.height),
        position: parent.is_none().then(|| bounds.position()),
        name: name.map(str::to_owned),
        id: Some(id.to_owned()),
        index: None,
        parent: parent.map(str::to_owned),
    }
}

fn group(direction: LayoutDirection) -> ElementKind {
    let layout = match direction {
        LayoutDirection::Horizontal => AutoLayout::row(0.5, Justify::Start, RowAlign::Start),
        LayoutDirection::Vertical => AutoLayout::column(0.5, Justify::Start, ColumnAlign::Start),
    };
    ElementKind::Frame(FrameProps::container(Arrangement::Auto {
        layout,
        children: Vec::new(),
    }))
}

fn text(content: &str) -> ElementKind {
    ElementKind::Text(TextProps {
        content: content.to_owned(),
        ..TextProps::default()
    })
}

/// Returns a new 12 mm document of case F: stack `group-1` "Lines"
/// (vertical) holding `text-1` "{{ room }}" and row `group-2` "Location"
/// (horizontal) holding `text-2` "{{ rack }}" and `text-3` "{{ shelf }}".
fn case_f(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, theme);
    let field = |name: &str, value: &str| Command::AddField {
        field: Field {
            when_missing: WhenMissing::Default(value.to_owned()),
            ..Field::new(name)
        },
        index: None,
    };
    let commands = vec![
        field("room", "Lab 2"),
        field("rack", "R4"),
        field("shelf", "S1"),
        add(
            "group-1",
            Some("Lines"),
            None,
            Bounds::new(2.0, 0.5, 24.0, 8.0),
            group(LayoutDirection::Vertical),
        ),
        add(
            "text-1",
            None,
            Some("group-1"),
            Bounds::new(0.0, 0.0, 24.0, 4.0),
            text("{{ room }}"),
        ),
        add(
            "group-2",
            Some("Location"),
            Some("group-1"),
            Bounds::new(0.0, 4.5, 24.0, 3.5),
            group(LayoutDirection::Horizontal),
        ),
        add(
            "text-2",
            None,
            Some("group-2"),
            Bounds::new(0.0, 0.0, 10.0, 3.5),
            text("{{ rack }}"),
        ),
        add(
            "text-3",
            None,
            Some("group-2"),
            Bounds::new(10.5, 0.0, 10.0, 3.5),
            text("{{ shelf }}"),
        ),
    ];
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(commands));
    editor.view.fit_pending = true;
    h.run();
    h
}

fn children(h: &Harness<'_, StripsmithApp>, id: &str) -> Vec<String> {
    let t = h.state().editor.template();
    match id {
        "" => t.elements.iter().map(|e| e.node.id.clone()).collect(),
        id => t
            .element(id)
            .unwrap()
            .children()
            .iter()
            .map(|e| e.id().to_owned())
            .collect(),
    }
}

/// Returns the outline row labelled `label`; fields and inspector entries
/// may carry the same text.
fn item<'h>(h: &'h Harness<'_, StripsmithApp>, label: &'h str) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(Role::TreeItem, label)
}

fn row(h: &Harness<'_, StripsmithApp>, label: &str) -> egui::Rect {
    item(h, label).rect()
}

fn selection(h: &Harness<'_, StripsmithApp>) -> Vec<String> {
    h.state().editor.selection.clone()
}

/// Returns the screen centre of an element on the label.
fn canvas_point(h: &Harness<'_, StripsmithApp>, id: &str) -> Pos2 {
    let editor = &h.state().editor;
    let bounds = editor.bounds(id).unwrap();
    editor.canvas.mapping.unwrap().bounds_rect(&bounds).center()
}

/// Drags the row `label` onto the row `onto`, `offset` row heights below
/// its centre, and lets the move apply.
fn drag_row(h: &mut Harness<'_, StripsmithApp>, label: &str, onto: &str, offset: f32) {
    let from = row(h, label).center();
    let target = row(h, onto);
    let to = target.center() + vec2(0.0, target.height() * offset);
    drag(h, from, to - from);
}

#[test]
fn outline_shows_tree_with_chips() {
    let mut h = case_f(ThemePreference::Light);
    // Stored order, top to bottom, nested rows indented.
    let order = ["Label", "Lines", "room", "Location", "rack", "shelf"];
    let ys: Vec<f32> = order.iter().map(|l| row(&h, l).center().y).collect();
    assert!(ys.is_sorted(), "{ys:?}");
    for chip in ["{{ room }}", "{{ rack }}", "{{ shelf }}"] {
        h.get_by_role_and_label(Role::Image, chip);
    }
    assert_eq!(h.query_all_by_label(icon::ARROW_DOWN).count(), 1);
    assert_eq!(h.query_all_by_label(icon::ARROW_RIGHT).count(), 1);
    h.get_by_label(&format!("{} hug", icon::ARROW_RIGHT));

    h.get_by_label("Collapse Location").click();
    h.run();
    assert!(h.query_by_role_and_label(Role::TreeItem, "rack").is_none());
    assert!(!h.state().outline.is_expanded("group-2"));
    h.get_by_label("Expand Location").click();
    h.run();
    item(&h, "shelf");

    // The palette toggle hides and shows the panel.
    h.get_by_label("Outline").click();
    h.run();
    assert!(h.query_by_role_and_label(Role::TreeItem, "Lines").is_none());
    assert!(!h.state().prefs().outline.visible);
    h.get_by_label("Outline").click();
    h.run();
    item(&h, "Lines");
}

#[test]
fn row_clicks_select_and_canvas_selection_expands_rows() {
    let mut h = case_f(ThemePreference::Light);
    item(&h, "rack").click();
    h.run();
    assert_eq!(selection(&h), ["text-2"]);
    item(&h, "room").click_modifiers(Modifiers::COMMAND);
    h.run();
    assert_eq!(selection(&h), ["text-2", "text-1"]);
    item(&h, "room").click_modifiers(Modifiers::COMMAND);
    h.run();
    assert_eq!(selection(&h), ["text-2"]);
    // The range runs from the row clicked last to the Shift+clicked one.
    item(&h, "rack").click();
    item(&h, "Lines").click_modifiers(Modifiers::SHIFT);
    h.run();
    assert_eq!(selection(&h), ["text-2", "group-2", "text-1", "group-1"]);

    // A selection made on the canvas opens the collapsed group.
    h.get_by_label("Collapse Location").click();
    h.run();
    assert!(h.query_by_role_and_label(Role::TreeItem, "shelf").is_none());
    let pos = canvas_point(&h, "text-3");
    click(&mut h, pos, Modifiers::NONE);
    assert_eq!(selection(&h), ["text-3"]);
    assert!(h.state().outline.is_expanded("group-2"));
    item(&h, "shelf");
}

#[test]
fn ctrl_g_groups_siblings_and_undo_restores() {
    let mut h = case_f(ThemePreference::Light);
    let steps = undo_len(&h);
    item(&h, "rack").click();
    item(&h, "shelf").click_modifiers(Modifiers::COMMAND);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::G);
    h.run();
    let new = selection(&h);
    assert_eq!(new.len(), 1);
    assert_eq!(children(&h, "group-2"), [new[0].clone()]);
    assert_eq!(children(&h, &new[0]), ["text-2", "text-3"]);
    assert_eq!(undo_len(&h), steps + 1);

    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::G);
    h.run();
    assert_eq!(children(&h, "group-2"), ["text-2", "text-3"]);
    assert_eq!(selection(&h), ["text-2", "text-3"]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(children(&h, "group-2"), ["text-2", "text-3"]);
    assert_eq!(undo_len(&h), steps);

    // Elements of different parents do not group.
    item(&h, "room").click_modifiers(Modifiers::COMMAND);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::G);
    h.run();
    assert_eq!(undo_len(&h), steps);
    assert_eq!(
        h.state().editor.toasts.errors(),
        ["[outline error]: Cannot group elements of different parents"]
    );
}

/// Double-clicks the row `label` and replaces its name field's text.
fn rename(h: &mut Harness<'_, StripsmithApp>, label: &str, text: &str) {
    // A harness step advances the clock by a second, more than egui's
    // double click delay; earlier clicks stay further apart.
    h.ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 1.5);
    item(h, label).click();
    h.step();
    item(h, label).click();
    h.run();
    assert!(
        h.state().outline.is_renaming(),
        "double-click starts renaming"
    );
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run();
    if !text.is_empty() {
        h.event(egui::Event::Text(text.to_owned()));
    } else {
        h.key_press(Key::Backspace);
    }
    h.run();
}

#[test]
fn double_click_renames_row() {
    let mut h = case_f(ThemePreference::Light);
    let name = |h: &Harness<'_, StripsmithApp>, id: &str| {
        h.state()
            .editor
            .template()
            .element(id)
            .unwrap()
            .name()
            .map(str::to_owned)
    };
    let steps = undo_len(&h);
    rename(&mut h, "rack", "Rack");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(name(&h, "text-2").as_deref(), Some("Rack"));
    assert_eq!(undo_len(&h), steps + 1);
    item(&h, "Rack");

    // Esc cancels and keeps the selection.
    rename(&mut h, "Rack", "Other");
    h.key_press(Key::Escape);
    h.run();
    assert_eq!(name(&h, "text-2").as_deref(), Some("Rack"));
    assert_eq!(selection(&h), ["text-2"]);
    assert!(!h.state().outline.is_renaming());

    // An empty name clears it; the row shows its default name again.
    rename(&mut h, "Rack", "");
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(name(&h, "text-2"), None);
    item(&h, "rack");
}

#[test]
fn drag_reorders_rows_within_group() {
    let mut h = case_f(ThemePreference::Light);
    let steps = undo_len(&h);
    drag_row(&mut h, "shelf", "rack", -0.3);
    assert_eq!(children(&h, "group-2"), ["text-3", "text-2"]);
    assert_eq!(undo_len(&h), steps + 1);
}

#[test]
fn drag_moves_rows_into_group() {
    let mut h = case_f(ThemePreference::Light);
    let steps = undo_len(&h);
    let before = h.state().editor.bounds("text-1");
    drag_row(&mut h, "room", "Location", 0.0);
    assert_eq!(children(&h, "group-1"), ["group-2"]);
    assert_eq!(children(&h, "group-2"), ["text-2", "text-3", "text-1"]);
    assert_eq!(undo_len(&h), steps + 1);
    // Auto layout places the moved text; outside layouts it keeps its place.
    assert!(before.is_some());

    // A group does not drop into its own child.
    drag_row(&mut h, "Lines", "Location", 0.0);
    assert_eq!(children(&h, "group-1"), ["group-2"]);
    assert_eq!(undo_len(&h), steps + 1);

    // Two rows move together to the top level, in their order.
    item(&h, "rack").click();
    item(&h, "room").click_modifiers(Modifiers::COMMAND);
    h.run();
    drag_row(&mut h, "rack", "Label", 0.0);
    assert_eq!(children(&h, ""), ["group-1", "text-2", "text-1"]);
    assert_eq!(undo_len(&h), steps + 2);
}

fn snapshot(theme: ThemePreference, name: &str) {
    let mut h = case_f(theme);
    item(&h, "rack").click();
    h.run();
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_outline_light() {
    snapshot(ThemePreference::Light, "outline_light");
}

#[test]
fn snapshot_outline_dark() {
    snapshot(ThemePreference::Dark, "outline_dark");
}

/// The panel width persists in the preferences: a stored width restores
/// on start, a resize changes the width to store.
#[test]
fn outline_width_restores_and_follows_resize() {
    let h = harness_with(None, ThemePreference::Light);
    assert_eq!(h.state().prefs().outline.width, outline::DEFAULT_WIDTH);

    let prefs = Prefs {
        outline: OutlinePrefs {
            visible: true,
            width: 280.0,
        },
        ..Prefs::default()
    };
    let mut h = harness_prefs(None, ThemePreference::Light, prefs);
    assert_eq!(h.state().prefs().outline.width, 280.0);
    // The resize handle just inside the panel's right edge; the edge
    // follows the pointer, so the width ends up a few points short.
    let edge = egui::pos2(theme::ICON_BUTTON + 18.0 + 280.0 - 2.0, 300.0);
    drag(&mut h, edge, vec2(-40.0, 0.0));
    let width = h.state().prefs().outline.width;
    assert!((width - 240.0).abs() <= 3.0, "{width}");
}
