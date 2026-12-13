//! The dynamic-layout workflow on egui_kittest, from an empty template:
//! fields, column headers dragged onto the label, styles, rubber band,
//! Shift+A auto layout with its hover preview, and the label length per
//! data row in the data panel and the status bar.

mod common;

use common::*;
use eframe::egui::{Key, Modifiers, Pos2, Rect, ThemePreference, accesskit::Role, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_app::Row;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::actions::EditAction;
use stripsmith_model::{
    Bounds, Color, Command, CrossAlign, Element, ElementKind, Field, FontSize, LayoutDirection,
    SizeMode, TapeSpec,
};

const AUTO_LAYOUT: &str = "Auto layout (Shift+A)";

fn row(room: &str, rack: &str, shelf: &str) -> Row {
    serde_json::from_value(json!({ "room": room, "rack": rack, "shelf": shelf })).unwrap()
}

/// Returns a new document on 24 mm tape with the fields room, rack and
/// shelf and three data rows of different lengths; no elements.
fn empty_with_fields(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, theme);
    let mut commands = vec![Command::SetTape {
        tape: TapeSpec::laminated(24.0, Color::White, Color::Black),
    }];
    for name in ["room", "rack", "shelf"] {
        commands.push(Command::AddField {
            field: Field {
                required: false,
                ..Field::new(name)
            },
            index: None,
        });
    }
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(commands));
    editor.data.set_rows(vec![
        row("Lab 3", "Cabinet A", "Shelf 12, top"),
        row("Store", "R2", "S1"),
        row("Workshop basement", "Cabinet 14", "Shelf 3"),
    ]);
    editor.view.fit_pending = true;
    h.run();
    h
}

/// Returns the screen rectangle of the data panel's column header of
/// `field`: the lowest label of that name (the fields editor of the
/// inspector shows the name too).
fn header_rect(h: &Harness<'_, StripsmithApp>, field: &str) -> Rect {
    h.get_all_by_label(field)
        .filter(|n| n.accesskit_node().role() == Role::Label)
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("column header")
}

/// Drags the column header of `field` onto the label at `(x, y)` mm.
fn drop_header(h: &mut Harness<'_, StripsmithApp>, field: &str, x: f64, y: f64) {
    let from = header_rect(h, field).center();
    let to = screen_of(h, x, y);
    // Alt keeps the drop point free of snapping, so bounds are exact.
    drag_with(h, from, to - from, Modifiers::ALT);
}

fn element(h: &Harness<'_, StripsmithApp>, id: &str) -> Element {
    h.state().editor.template().element(id).unwrap().clone()
}

fn text_props(e: &Element) -> &stripsmith_model::TextProps {
    match &e.kind {
        ElementKind::Text(t) => t,
        _ => panic!("text expected"),
    }
}

/// Drops room on top, rack below left and shelf below right of it.
fn three_texts(h: &mut Harness<'_, StripsmithApp>) {
    drop_header(h, "room", 2.0, 1.0);
    drop_header(h, "rack", 2.0, 10.0);
    let rack = element(h, "text-2").bounds;
    drop_header(h, "shelf", rack.right() + 1.5, 10.0);
}

/// Sets the point size, weight and slant of text `id` by command.
fn style(h: &mut Harness<'_, StripsmithApp>, id: &str, pt: f64, weight: u16, italic: bool) {
    let properties = serde_json::from_value(json!({
        "size": { "mode": "points", "pt": pt },
        "font": { "weight": weight, "italic": italic },
    }))
    .unwrap();
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![Command::UpdateElement {
        id: id.into(),
        properties,
    }]));
    h.run();
}

/// Fits the label, grown by the drops, into the canvas.
fn fit(h: &mut Harness<'_, StripsmithApp>) {
    h.state_mut().editor.view.fit_pending = true;
    h.run();
}

/// Selects all top-level elements with a rubber band around the label.
fn marquee_all(h: &mut Harness<'_, StripsmithApp>) {
    fit(h);
    let img = h.state().editor.canvas.mapping.unwrap().image_rect();
    let from = img.left_top() - vec2(20.0, 20.0);
    let to = img.right_bottom() + vec2(20.0, 20.0);
    drag(h, from, to - from);
}

fn is_disabled(h: &Harness<'_, StripsmithApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_disabled()
}

fn hover(h: &mut Harness<'_, StripsmithApp>, pos: Pos2) {
    h.hover_at(pos);
    h.run();
}

#[test]
fn header_drop_adds_a_bound_hug_text() {
    let mut h = empty_with_fields(ThemePreference::Light);
    let steps = undo_len(&h);
    drop_header(&mut h, "room", 2.0, 1.0);
    assert_eq!(undo_len(&h), steps + 1, "one undo step");
    assert_eq!(h.state().editor.selection, ["text-1"]);
    let e = element(&h, "text-1");
    let t = text_props(&e);
    assert_eq!(t.content, "{{ room }}");
    assert_eq!(t.size, FontSize::Points { pt: 14.0 });
    assert_eq!(
        (e.sizing.width.mode, e.sizing.height.mode),
        (SizeMode::Hug, SizeMode::Hug)
    );
    assert_eq!((e.bounds.x, e.bounds.y), (2.0, 1.0));
    // Measured: the stored bounds have the size the layout gives "Lab 3".
    let shown = h.state().editor.bounds("text-1").unwrap();
    assert!((e.bounds.w - shown.w).abs() < 0.02, "{e:?} vs {shown:?}");
    assert!((e.bounds.h - shown.h).abs() < 0.02, "{e:?} vs {shown:?}");

    // The next text takes the size of the most recent one.
    style(&mut h, "text-1", 20.0, 700, false);
    drop_header(&mut h, "rack", 2.0, 10.0);
    let t = element(&h, "text-2");
    assert_eq!(text_props(&t).size, FontSize::Points { pt: 20.0 });

    // Beside the label, below the tape: nothing.
    let n = h.state().editor.template().elements.len();
    let from = header_rect(&h, "shelf").center();
    let img = h.state().editor.canvas.mapping.unwrap().image_rect();
    let below = img.left_bottom() + vec2(10.0, 30.0);
    drag(&mut h, from, below - from);
    assert_eq!(h.state().editor.template().elements.len(), n);
}

#[test]
fn header_click_does_not_add_text() {
    let mut h = empty_with_fields(ThemePreference::Light);
    let at = header_rect(&h, "room").center();
    click(&mut h, at, Modifiers::NONE);
    assert!(h.state().editor.template().elements.is_empty());
}

#[test]
fn workflow_from_empty_template_to_auto_layout() {
    let mut h = empty_with_fields(ThemePreference::Light);
    three_texts(&mut h);
    style(&mut h, "text-1", 20.0, 700, false);
    style(&mut h, "text-2", 14.0, 400, true);
    marquee_all(&mut h);
    assert_eq!(
        h.state().editor.selection,
        ["text-1", "text-2", "text-3"],
        "the rubber band selects the three texts"
    );
    assert!(!is_disabled(&h, AUTO_LAYOUT));
    let steps = undo_len(&h);
    h.key_press_modifiers(Modifiers::SHIFT, Key::A);
    h.run();
    assert_eq!(undo_len(&h), steps + 1, "one undo step");

    let t = h.state().editor.template();
    assert_eq!(t.elements.len(), 1);
    let stack = &t.elements[0];
    assert_eq!(h.state().editor.selection, std::slice::from_ref(&stack.id));
    let l = stack.auto_layout().expect("stack layout");
    assert_eq!(l.direction, LayoutDirection::Vertical);
    assert_eq!(stack.children.len(), 2);
    assert_eq!(stack.children[0].id, "text-1");
    let line = &stack.children[1];
    let l = line.auto_layout().expect("row layout");
    assert_eq!(
        (l.direction, l.align),
        (LayoutDirection::Horizontal, CrossAlign::Baseline)
    );
    let ids: Vec<&str> = line.children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["text-2", "text-3"]);

    // The length follows each data row.
    h.run();
    let lengths: Vec<f64> = h
        .state()
        .editor
        .data
        .lengths
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .map(|r| *r.as_ref().unwrap())
        .collect();
    assert_eq!(lengths.len(), 3);
    assert!(
        lengths[1] < lengths[0] && lengths[0] < lengths[2],
        "{lengths:?}"
    );
    for (i, len) in lengths.iter().enumerate() {
        h.get_by_role_and_label(Role::Button, &format!("Row {}", i + 1))
            .click();
        h.run();
        let shown = h.state().editor.label_length_mm();
        assert!((shown - len).abs() < 1e-6, "row {i}: {shown} vs {len}");
        assert!(h.get_all_by_label(&format!("{len:.1} mm")).next().is_some());
    }
    let range = format!("{:.1}–{:.1} mm over 3 rows", lengths[1], lengths[2]);
    h.get_by_label(&range);
    // One row: the status bar shows its length only.
    h.state_mut()
        .editor
        .data
        .set_rows(vec![row("Store", "R2", "S1")]);
    h.run();
    assert!(h.query_by_label_contains("mm over").is_none());
    assert!(
        h.get_all_by_label(&format!("{:.1} mm", lengths[1]))
            .next()
            .is_some()
    );

    h.state_mut().editor.undo();
    h.run();
    assert_eq!(h.state().editor.template().elements.len(), 3);
}

#[test]
fn auto_layout_button_needs_two_siblings_without_overlap() {
    let mut h = empty_with_fields(ThemePreference::Light);
    three_texts(&mut h);
    assert_eq!(h.state().editor.selection, ["text-3"]);
    assert!(is_disabled(&h, AUTO_LAYOUT));
    assert_eq!(
        EditAction::AutoLayout.refusal(&h.state().editor).as_deref(),
        Some("Select two or more elements")
    );
    // Shift+A with one element changes nothing.
    let steps = undo_len(&h);
    h.key_press_modifiers(Modifiers::SHIFT, Key::A);
    h.run();
    assert_eq!(undo_len(&h), steps);

    // Shelf over rack: both in one row, overlapping along the tape.
    let rack = element(&h, "text-2").bounds;
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![Command::SetBounds {
        id: "text-3".into(),
        bounds: Bounds {
            x: rack.x + 2.0,
            ..rack
        },
    }]));
    editor.selection = vec!["text-2".into(), "text-3".into()];
    h.run();
    assert!(is_disabled(&h, AUTO_LAYOUT));
    let reason = EditAction::AutoLayout.refusal(&h.state().editor).unwrap();
    assert!(reason.contains("overlapping"), "{reason}");
}

#[test]
fn hovering_the_button_previews_the_groups() {
    let mut h = empty_with_fields(ThemePreference::Light);
    three_texts(&mut h);
    h.state_mut().editor.selection = vec!["text-1".into(), "text-2".into(), "text-3".into()];
    h.run();
    assert_eq!(h.state().editor.canvas.layout_preview, None);
    let button = h.get_by_label(AUTO_LAYOUT).rect().center();
    hover(&mut h, button);
    let preview = h.state().editor.canvas.layout_preview.clone();
    let group = preview.expect("preview while hovered").group;
    assert_eq!(group.children.len(), 2);
    assert_eq!(h.state().editor.template().elements.len(), 3, "not applied");
    hover(&mut h, Pos2::new(640.0, 300.0));
    assert_eq!(h.state().editor.canvas.layout_preview, None);
}

/// Three texts dropped and styled, ready for auto layout.
fn styled(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = empty_with_fields(theme);
    three_texts(&mut h);
    style(&mut h, "text-1", 20.0, 700, false);
    style(&mut h, "text-2", 14.0, 400, true);
    fit(&mut h);
    h
}

#[test]
fn snapshot_auto_layout_preview_light() {
    let mut h = styled(ThemePreference::Light);
    h.state_mut().editor.selection = vec!["text-1".into(), "text-2".into(), "text-3".into()];
    h.run();
    let button = h.get_by_label(AUTO_LAYOUT).rect().center();
    hover(&mut h, button);
    h.run();
    assert!(h.state().editor.canvas.layout_preview.is_some());
    snapshot(&mut h, "auto_layout_preview_light");
}

#[test]
fn snapshot_data_panel_lengths_light() {
    let mut h = styled(ThemePreference::Light);
    h.state_mut().editor.selection = vec!["text-1".into(), "text-2".into(), "text-3".into()];
    h.run();
    h.key_press_modifiers(Modifiers::SHIFT, Key::A);
    h.run();
    h.state_mut().editor.selection.clear();
    // Thumbnails render a few per frame.
    for _ in 0..4 {
        h.run();
    }
    h.remove_cursor();
    h.run();
    snapshot(&mut h, "data_panel_lengths_light");
}
