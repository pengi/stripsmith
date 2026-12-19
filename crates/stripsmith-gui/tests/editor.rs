//! Editor tests on egui_kittest: the sample bundle opens and renders,
//! clicks select, drags move with one undo step.

mod common;

use common::*;
use eframe::egui::{self, Modifiers, ThemePreference, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_app::Row;
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::ruler::THICKNESS;
use stripsmith_gui::state::lock_ws;
use stripsmith_gui::theme;
use stripsmith_model::{Bounds, Command};

#[test]
fn sample_opens_and_renders() {
    let h = harness(ThemePreference::Light);
    let app = h.state();
    let t = app.editor.template();
    assert_eq!(t.name, "Name tag");
    assert_eq!(t.elements.len(), 3);
    assert!(
        app.editor.toasts.errors().is_empty(),
        "{:?}",
        app.editor.toasts.errors()
    );
    assert_eq!(app.editor.preview.error(), None);
    assert!(app.editor.preview.issues().is_empty());
    assert!(!app.editor.is_dirty());
    assert_eq!(app.title(), "sample.strip — stripsmith");
    // The label fits inside the canvas after the initial fit.
    let mapping = app.editor.canvas.mapping.unwrap();
    let canvas = app.editor.canvas.rect.unwrap();
    assert!(canvas.contains_rect(mapping.image_rect()));
    // The media settings show beside the selection hint.
    h.get_by_label("Scale layout");
    h.get_by_label("Select an element to edit its properties");
    h.get_by_label("Undo (Ctrl+Z)");
}

#[test]
fn click_selects_topmost_and_empty_deselects() {
    let mut h = harness(ThemePreference::Light);
    // text-1 lies inside rect-1; the topmost element wins.
    let text = center_of(&h, "text-1");
    click(&mut h, text, Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["text-1"]);
    h.get_by_label("Text");

    let qr = center_of(&h, "qr-1");
    click(&mut h, qr, Modifiers::SHIFT);
    assert_eq!(h.state().editor.selection, ["text-1", "qr-1"]);
    click(&mut h, qr, Modifiers::SHIFT);
    assert_eq!(h.state().editor.selection, ["text-1"]);

    let canvas = h.state().editor.canvas.rect.unwrap();
    click(
        &mut h,
        canvas.left_top() + vec2(20.0, 20.0),
        Modifiers::NONE,
    );
    assert!(h.state().editor.selection.is_empty());
}

#[test]
fn drag_moves_and_one_undo_restores() {
    let mut h = harness(ThemePreference::Light);
    let before = bounds_of(&h, "text-1");
    let start = center_of(&h, "text-1");
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let by = vec2(-60.0, 12.0);
    // Alt turns snapping off; the bounds follow the pointer exactly.
    drag_with(&mut h, start, by, Modifiers::ALT);

    let after = bounds_of(&h, "text-1");
    assert_eq!(h.state().editor.selection, ["text-1"]);
    let expect_dx = mapping.to_mm_len(by.x);
    let expect_dy = mapping.to_mm_len(by.y);
    assert!((after.x - before.x - expect_dx).abs() < 0.11, "{after:?}");
    assert!((after.y - before.y - expect_dy).abs() < 0.11, "{after:?}");
    assert_eq!((after.width, after.height), (before.width, before.height));
    assert!(h.state().editor.is_dirty());
    // The other elements stay.
    assert_eq!(bounds_of(&h, "qr-1"), Bounds::new(0.5, 0.4, 9.0, 9.0));

    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(bounds_of(&h, "text-1"), before);
    assert!(!h.state().editor.info().can_undo, "drag is one undo step");
    assert!(!h.state().editor.is_dirty());
}

#[test]
fn handle_drag_resizes() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    let before = bounds_of(&h, "text-1");
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let right_mid = mapping.bounds_rect(&before).right_center();
    drag_with(&mut h, right_mid, vec2(-50.0, 30.0), Modifiers::ALT);
    let after = bounds_of(&h, "text-1");
    assert_eq!(
        (after.x, after.y, after.height),
        (before.x, before.y, before.height)
    );
    assert!((after.width - (before.width + mapping.to_mm_len(-50.0))).abs() < 0.11);
}

#[test]
fn keys_nudge_undo_and_delete() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "qr-1");
    click(&mut h, pos, Modifiers::NONE);
    let before = bounds_of(&h, "qr-1");
    h.key_press(egui::Key::ArrowRight);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::ArrowDown);
    h.run();
    let f = bounds_of(&h, "qr-1");
    assert!((f.x - (before.x + 0.1)).abs() < 1e-9 && (f.y - (before.y + 1.0)).abs() < 1e-9);

    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(bounds_of(&h, "qr-1"), before);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, egui::Key::Z);
    h.run();
    assert!((bounds_of(&h, "qr-1").x - (before.x + 0.1)).abs() < 1e-9);

    h.key_press(egui::Key::Delete);
    h.run();
    assert!(h.state().editor.template().element("qr-1").is_none());
    assert!(h.state().editor.selection.is_empty());
}

#[test]
fn inspector_drag_is_one_undo_step() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    let before = bounds_of(&h, "text-1");
    let rect = h
        .get_all_by_label("Width")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::SpinButton)
        .expect("width field")
        .rect();
    drag(&mut h, rect.center(), vec2(40.0, 0.0));
    let after = bounds_of(&h, "text-1");
    assert!(after.width > before.width, "{after:?}");
    assert_eq!(
        h.state()
            .editor
            .ws()
            .document(&h.state().editor.doc)
            .unwrap()
            .document
            .undo
            .len(),
        1
    );

    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(bounds_of(&h, "text-1"), before);
}

fn snapshot(theme: ThemePreference, name: &str) {
    let mut h = harness(theme);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_light() {
    snapshot(ThemePreference::Light, "editor_light");
}

#[test]
fn snapshot_dark() {
    snapshot(ThemePreference::Dark, "editor_dark");
}

/// Returns the screen rectangles of the lines across the whole ruler in
/// the cursor's colour: on the top ruler, then on the left one.
fn cursor_lines(h: &Harness<'_, StripsmithApp>) -> Vec<egui::Rect> {
    let canvas = h.state().editor.canvas.rect.unwrap();
    let text = theme::palette(egui::Theme::Light).text;
    let mut lines: Vec<egui::Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == text => Some(r.rect),
            _ => None,
        })
        .filter(|r| {
            let top = r.bottom() == canvas.top() && r.height() == THICKNESS;
            let left = r.right() == canvas.left() && r.width() == THICKNESS;
            top || left
        })
        .collect();
    lines.sort_by(|a, b| b.height().total_cmp(&a.height()));
    lines
}

/// The rulers mark the pointer while it is over the canvas, also during a
/// drag that started on it, and nowhere else.
#[test]
fn rulers_mark_the_pointer_over_the_canvas() {
    let mut h = harness(ThemePreference::Light);
    let canvas = h.state().editor.canvas.rect.unwrap();
    assert!(cursor_lines(&h).is_empty());
    let pos = center_of(&h, "text-1").round();
    h.hover_at(pos);
    h.run();
    let at = |h: &Harness<'_, StripsmithApp>| {
        let lines = cursor_lines(h);
        assert_eq!(lines.len(), 2, "{lines:?}");
        pos2(lines[0].left(), lines[1].top())
    };
    assert_eq!(at(&h), pos);
    h.drag_at(pos);
    h.run();
    h.hover_at(pos + vec2(30.0, 8.0));
    h.run();
    assert_eq!(at(&h), pos + vec2(30.0, 8.0));
    // On a ruler and on another panel.
    for outside in [canvas.left_top() + vec2(50.0, -8.0), pos2(1100.0, 300.0)] {
        h.hover_at(outside);
        h.run();
        assert!(cursor_lines(&h).is_empty(), "{outside:?}");
    }
    h.drop_at(pos);
    h.run();
}

/// Clicks and drags that start on a ruler leave the selection and the
/// elements alone, also with the label scrolled below the ruler.
#[test]
fn rulers_take_no_canvas_input() {
    let mut h = harness(ThemePreference::Light);
    let text = center_of(&h, "text-1");
    click(&mut h, text, Modifiers::NONE);
    let canvas = h.state().editor.canvas.rect.unwrap();
    // The QR code moves under the left ruler, then under the top one.
    for target in [
        canvas.left_center() - vec2(THICKNESS / 2.0, 0.0),
        canvas.center_top() - vec2(0.0, THICKNESS / 2.0),
    ] {
        let shift = target - center_of(&h, "qr-1");
        let view = &mut h.state_mut().editor.view;
        view.pan += shift;
        view.fitted = false;
        h.run();
        assert!(center_of(&h, "qr-1").distance(target) < 0.01);
        let before = bounds_of(&h, "qr-1");
        click(&mut h, target, Modifiers::NONE);
        assert_eq!(h.state().editor.selection, ["text-1"]);
        drag(&mut h, target, vec2(60.0, 60.0));
        assert_eq!(h.state().editor.selection, ["text-1"]);
        assert_eq!(bounds_of(&h, "qr-1"), before);
        assert!(!h.state().editor.is_dirty());
    }
}

/// The selection band on the rulers follows a dragged element before the
/// document changes.
#[test]
fn rulers_follow_a_drag() {
    let mut h = harness(ThemePreference::Light);
    let accent = theme::palette(egui::Theme::Light).accent;
    // The bar along the canvas edge of the top ruler.
    let bar = |h: &Harness<'_, StripsmithApp>| {
        let canvas = h.state().editor.canvas.rect.unwrap();
        let bars: Vec<egui::Rect> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == accent => Some(r.rect),
                _ => None,
            })
            .filter(|r| r.bottom() == canvas.top() && r.width() > THICKNESS)
            .collect();
        assert_eq!(bars.len(), 1, "{bars:?}");
        bars[0].x_range()
    };
    let qr = center_of(&h, "qr-1");
    click(&mut h, qr, Modifiers::NONE);
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let shown = mapping.bounds_rect(&bounds_of(&h, "qr-1"));
    let before = bar(&h);
    assert_eq!(before, shown.x_range());
    h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    h.drag_at(qr);
    h.run();
    h.hover_at(qr + vec2(80.0, 0.0));
    h.run();
    assert!(h.state().editor.canvas.is_dragging());
    assert!(!h.state().editor.is_dirty());
    let after = bar(&h);
    // Positions round to 0.1 mm.
    let tenth = 0.1 * mapping.points_per_mm() as f32;
    assert!((after.min - before.min - 80.0).abs() <= tenth, "{after:?}");
    assert!((after.span() - before.span()).abs() < 0.01);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));

    // Two selected elements: the extent of both.
    h.drop_at(qr);
    h.run();
    let text = center_of(&h, "text-1");
    click(&mut h, text, Modifiers::SHIFT);
    let both = ["qr-1", "text-1"].map(|id| mapping.bounds_rect(&bounds_of(&h, id)).x_range());
    assert_eq!(bar(&h), both[0].union(both[1]));
}

#[test]
fn snapshot_rulers_with_pointer() {
    let mut h = harness(ThemePreference::Light);
    let qr = center_of(&h, "qr-1");
    click(&mut h, qr, Modifiers::NONE);
    let text = center_of(&h, "text-1");
    h.hover_at(text);
    h.run();
    common::snapshot(&mut h, "canvas_rulers_light");
}

/// Frames never wait for the workspace while another client holds it, as
/// MCP tool calls do: the canvas, a drag's live preview, the data panel's
/// lengths and thumbnails and the print dialog queue their renders on the
/// preview worker, which catches up once the workspace is free. A
/// blocking lock in a frame would deadlock this test.
#[test]
fn frame_skips_a_held_workspace() {
    let mut h = harness_background(ThemePreference::Light);
    wait_previews(&mut h);
    assert!(h.state().editor.preview.image().is_some());
    let workspace = h.state().editor.workspace.clone();
    let doc = h.state().editor.doc.clone();
    let start = center_of(&h, "text-1");
    let row = |name: &str| -> Row { serde_json::from_value(json!({ "name": name })).unwrap() };

    // Rows typed in before the lock: the canvas shows row 2, the data
    // panel measures and draws both.
    let editor = &mut h.state_mut().editor;
    editor.set_rows(vec![row("Ada"), row("Grace Hopper")]);
    editor.show_row(1);

    let mut ws = lock_ws(&workspace);
    ws.edit_rows(&doc, |r| {
        r.append(vec![row("Alan Turing")]);
        Ok(())
    })
    .unwrap();
    ws.apply(
        &doc,
        vec![Command::RenameTemplate {
            name: "Renamed".to_owned(),
        }],
    )
    .unwrap();
    h.step();
    assert_eq!(h.state().editor.template().name, "Name tag");
    assert_eq!(h.state().editor.rows().count(), 2);
    // A drag of the text queues its drafts; it selects the text, which
    // the workspace learns later.
    h.event(egui::Event::ModifiersChanged(Modifiers::ALT));
    h.hover_at(start);
    h.step();
    h.drag_at(start);
    h.step();
    for i in 1..=4 {
        h.hover_at(start + vec2(-10.0 * i as f32, 0.0));
        h.step();
    }
    assert!(h.state().editor.canvas.is_dragging());
    assert!(!h.state().editor.live.is_showing());
    drop(ws);

    wait_previews(&mut h);
    let editor = &h.state().editor;
    assert_eq!(editor.template().name, "Renamed");
    assert_eq!(editor.rows().count(), 3);
    assert!(editor.live.is_showing(), "draft of the drag");
    assert_eq!(editor.preview.data(), Some(&row("Grace Hopper")));
    let lengths: Vec<_> = (0..3).map(|i| editor.row_length(i).cloned()).collect();
    assert!(
        lengths
            .iter()
            .all(|l| matches!(l, Some(Ok(mm)) if *mm > 0.0)),
        "{lengths:?}"
    );
    assert_eq!(lock_ws(&workspace).editor_selection(), ["text-1"]);
    let before = bounds_of(&h, "text-1");
    h.drop_at(start + vec2(-40.0, 0.0));
    wait_previews(&mut h);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    assert!(bounds_of(&h, "text-1").x < before.x);

    // The print dialog renders its previews on the worker too.
    let ws = lock_ws(&workspace);
    h.state_mut().open_print_dialog();
    h.step();
    h.step();
    assert!(h.state().print.open);
    drop(ws);
    wait_previews(&mut h);
    h.get_by_label_contains("3 labels, ");
    assert!(h.query_by_label_contains("3 labels, 0 mm").is_none());
}
