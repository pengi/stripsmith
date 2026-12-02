//! Editor tests on egui_kittest: the sample bundle opens and renders,
//! clicks select, drags move with one undo step.

use std::path::PathBuf;

use eframe::egui::{self, Modifiers, PointerButton, Pos2, ThemePreference, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use stripsmith_app::WorkspaceOptions;
use stripsmith_gui::{AppOptions, StripsmithApp};
use stripsmith_model::Frame;

fn crates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Returns the app with the sample bundle open, fonts from the render
/// fixtures only, so output does not depend on installed fonts.
fn harness(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let options = AppOptions {
        path: Some(crates_dir().join("stripsmith-bundle/tests/fixtures/sample.strip")),
        workspace: WorkspaceOptions {
            system_fonts: false,
            font_dirs: vec![crates_dir().join("stripsmith-render/tests/fixtures/fonts")],
        },
        theme: Some(theme),
    };
    // The harness sets its own theme after building the app.
    let harness_theme = match theme {
        ThemePreference::Light => egui::Theme::Light,
        _ => egui::Theme::Dark,
    };
    let mut h = Harness::builder()
        .with_size(vec2(1280.0, 800.0))
        .with_theme(harness_theme)
        .build_eframe(move |cc| StripsmithApp::new(&cc.egui_ctx, options));
    h.run();
    h
}

fn frame_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Frame {
    h.state().editor.template().element(id).unwrap().frame
}

/// Returns the screen centre of an element's frame.
fn center_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Pos2 {
    let mapping = h.state().editor.canvas.mapping.expect("canvas laid out");
    mapping.frame_rect(&frame_of(h, id)).center()
}

fn click(h: &mut Harness<'_, StripsmithApp>, pos: Pos2, modifiers: Modifiers) {
    h.hover_at(pos);
    h.run();
    for pressed in [true, false] {
        h.event_modifiers(
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            },
            modifiers,
        );
    }
    h.run();
}

fn drag(h: &mut Harness<'_, StripsmithApp>, from: Pos2, by: Vec2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for i in 1..=8 {
        h.hover_at(from + by * (i as f32 / 8.0));
        h.run();
    }
    h.drop_at(from + by);
    h.run();
}

#[test]
fn sample_opens_and_renders() {
    let h = harness(ThemePreference::Light);
    let app = h.state();
    let t = app.editor.template();
    assert_eq!(t.name, "Name tag");
    assert_eq!(t.elements.len(), 3);
    assert!(app.editor.errors.is_empty(), "{:?}", app.editor.errors);
    assert_eq!(app.editor.preview.error, None);
    assert_eq!(app.editor.preview.issue_count, 0);
    assert!(!app.editor.is_dirty());
    assert_eq!(app.title(), "sample.strip — stripsmith");
    // The label fits inside the canvas after the initial fit.
    let mapping = app.editor.canvas.mapping.unwrap();
    let canvas = app.editor.canvas.rect.unwrap();
    assert!(canvas.contains_rect(mapping.image_rect()));
    // Template settings show without a selection.
    h.get_by_label("Template");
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
    let before = frame_of(&h, "text-1");
    let start = center_of(&h, "text-1");
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let by = vec2(-60.0, 12.0);
    drag(&mut h, start, by);

    let after = frame_of(&h, "text-1");
    assert_eq!(h.state().editor.selection, ["text-1"]);
    let expect_dx = mapping.to_mm_len(by.x);
    let expect_dy = mapping.to_mm_len(by.y);
    assert!((after.x - before.x - expect_dx).abs() < 0.11, "{after:?}");
    assert!((after.y - before.y - expect_dy).abs() < 0.11, "{after:?}");
    assert_eq!((after.w, after.h), (before.w, before.h));
    assert!(h.state().editor.is_dirty());
    // The other elements stay.
    assert_eq!(frame_of(&h, "qr-1"), Frame::new(0.5, 0.4, 9.0, 9.0));

    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(frame_of(&h, "text-1"), before);
    assert!(!h.state().editor.info().can_undo, "drag is one undo step");
    assert!(!h.state().editor.is_dirty());
}

#[test]
fn handle_drag_resizes() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    let before = frame_of(&h, "text-1");
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let right_mid = mapping.frame_rect(&before).right_center();
    drag(&mut h, right_mid, vec2(-50.0, 30.0));
    let after = frame_of(&h, "text-1");
    assert_eq!((after.x, after.y, after.h), (before.x, before.y, before.h));
    assert!((after.w - (before.w + mapping.to_mm_len(-50.0))).abs() < 0.11);
}

#[test]
fn keys_nudge_undo_and_delete() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "qr-1");
    click(&mut h, pos, Modifiers::NONE);
    let before = frame_of(&h, "qr-1");
    h.key_press(egui::Key::ArrowRight);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::ArrowDown);
    h.run();
    let f = frame_of(&h, "qr-1");
    assert!((f.x - (before.x + 0.1)).abs() < 1e-9 && (f.y - (before.y + 1.0)).abs() < 1e-9);

    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert_eq!(frame_of(&h, "qr-1"), before);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, egui::Key::Z);
    h.run();
    assert!((frame_of(&h, "qr-1").x - (before.x + 0.1)).abs() < 1e-9);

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
    let before = frame_of(&h, "text-1");
    // The width field: first widget labelled "Size" that is a drag value.
    let rect = h
        .get_all_by_label("Size")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::SpinButton)
        .expect("width field")
        .rect();
    drag(&mut h, rect.center(), vec2(40.0, 0.0));
    let after = frame_of(&h, "text-1");
    assert!(after.w > before.w, "{after:?}");
    assert_eq!(
        h.state()
            .editor
            .workspace
            .document(&h.state().editor.doc)
            .unwrap()
            .document
            .undo
            .len(),
        1
    );

    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(frame_of(&h, "text-1"), before);
}

fn snapshot(theme: ThemePreference, name: &str) {
    let mut h = harness(theme);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    h.remove_cursor();
    h.run();
    h.snapshot(name);
}

#[test]
fn snapshot_light() {
    snapshot(ThemePreference::Light, "editor_light");
}

#[test]
fn snapshot_dark() {
    snapshot(ThemePreference::Dark, "editor_dark");
}
