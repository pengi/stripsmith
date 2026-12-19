//! Editing tests on egui_kittest: element creation from the palette,
//! inspector edits, snapping, rubber band, arrange actions, clipboard,
//! field renames and text editing on the canvas.

mod common;

use common::*;
use eframe::egui::{self, Modifiers, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::tools::Tool;
use stripsmith_model::{
    Arrangement, Bounds, Command, Element, ElementKind, FrameProps, LineDirection, MaterialType,
    Point, Rotation, Stroke, Symbology, TextProps, WhenMissing,
};

fn element_ids(h: &Harness<'_, StripsmithApp>) -> Vec<String> {
    h.state()
        .editor
        .template()
        .elements
        .iter()
        .map(|e| e.node.id.clone())
        .collect()
}

#[test]
fn palette_creates_each_kind() {
    let mut h = harness(ThemePreference::Light);
    let png = crates_dir().join("stripsmith-render/tests/golden/sample_12mm.png");
    h.state_mut().editor.image_picker = Box::new(move || Some(png.clone()));
    let cases = [
        (Tool::Text, "Text tool", "text-2"),
        (Tool::Barcode, "Barcode tool", "barcode-1"),
        (Tool::Qr, "QR code tool", "qr-2"),
        (Tool::Image, "Image tool", "image-1"),
        (Tool::Rect, "Rectangle tool", "frame-1"),
        (Tool::Line, "Line tool", "line-1"),
    ];
    for (tool, label, id) in cases {
        let steps = undo_len(&h);
        h.get_by_label(label).click();
        h.run();
        assert_eq!(h.state().editor.tool, tool);
        // Away from element edges and centres, so nothing snaps.
        let from = screen_of(&h, 13.33, 1.27);
        let to = screen_of(&h, 27.71, 7.13);
        drag(&mut h, from, to - from);
        let e = h.state().editor.template().node(id).cloned();
        let e = e.unwrap_or_else(|| panic!("{label} created {id}: {:?}", element_ids(&h)));
        let b = bounds_of(&h, id);
        assert_eq!(h.state().editor.tool, Tool::Select, "{label}");
        assert_eq!(h.state().editor.selection, [id], "{label}");
        assert_eq!(undo_len(&h), steps + 1, "{label}: one undo step");
        assert!(
            (b.x - 13.3).abs() < 0.11 && (b.right() - 27.7).abs() < 0.11,
            "{label}: {b:?}"
        );
        match (&e.kind, tool) {
            (ElementKind::Text(_), Tool::Text)
            | (ElementKind::Barcode(_), Tool::Barcode)
            | (ElementKind::Qr(_), Tool::Qr) => {}
            // The rectangle tool draws an empty frame with an outline.
            (ElementKind::Frame(f), Tool::Rect) => assert_eq!(*f, FrameProps::rectangle()),
            (ElementKind::Image(i), Tool::Image) => {
                assert_eq!(i.asset, "assets/sample_12mm.png");
                let editor = &h.state().editor;
                let ws = editor.ws();
                assert!(
                    ws.document(&editor.doc)
                        .unwrap()
                        .resources
                        .assets
                        .contains_key(&i.asset)
                );
            }
            (ElementKind::Line(l), Tool::Line) => {
                // 14.4 mm along, 5.9 mm across: shallow enough for a
                // horizontal line.
                assert_eq!(l.direction, LineDirection::Horizontal);
            }
            (kind, _) => panic!("{label} created {}", kind.type_name()),
        }
    }
    assert!(
        h.state().editor.toasts.errors().is_empty(),
        "{:?}",
        h.state().editor.toasts.errors()
    );
    // The image tool's asset add is not an undo step: one undo removes the
    // line, five more the rest, back to the saved state apart from assets.
    for _ in 0..6 {
        h.state_mut().editor.undo();
    }
    assert_eq!(element_ids(&h), ["rect-1", "qr-1", "text-1"]);
}

#[test]
fn click_with_tool_creates_default_size() {
    let mut h = harness(ThemePreference::Light);
    h.get_by_label("QR code tool").click();
    h.run();
    let at = screen_of(&h, 30.33, 0.53);
    click(&mut h, at, Modifiers::NONE);
    let f = bounds_of(&h, "qr-2");
    assert_eq!((f.x, f.y), (30.3, 0.0));
    // A square of the printable height of 12 mm tape, narrow quiet zone.
    assert_eq!((f.width, f.height), (9.87, 9.87));
    match h.state().editor.template().element("qr-2").unwrap().kind() {
        ElementKind::Qr(q) => assert_eq!(q.quiet_zone, 2),
        k => panic!("{}", k.type_name()),
    }
    assert_eq!(h.state().editor.tool, Tool::Select);
}

/// Returns the accesskit node of the combo box labelled `label`.
fn combo<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_all_by_label(label)
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::ComboBox)
        .unwrap_or_else(|| panic!("combo box {label}"))
}

#[test]
fn symbology_edit_is_one_undo_step() {
    let mut h = harness(ThemePreference::Light);
    h.get_by_label("Barcode tool").click();
    h.run();
    let from = screen_of(&h, 13.33, 1.27);
    let to = screen_of(&h, 40.0, 8.0);
    drag(&mut h, from, to - from);
    let steps = undo_len(&h);
    reveal(&mut h, "Symbology");
    combo(&h, "Symbology").click();
    h.run();
    h.get_by_label("Code 39").click();
    h.run();
    let kind = |h: &Harness<'_, StripsmithApp>| match h
        .state()
        .editor
        .template()
        .element("barcode-1")
        .unwrap()
        .kind()
    {
        ElementKind::Barcode(b) => b.symbology,
        k => panic!("{}", k.type_name()),
    };
    assert_eq!(kind(&h), Symbology::Code39);
    assert_eq!(undo_len(&h), steps + 1);
    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(kind(&h), Symbology::Code128);
}

#[test]
fn snapping_aligns_left_edges_and_alt_disables() {
    for (modifiers, expect) in [(Modifiers::NONE, 9.5), (Modifiers::ALT, 9.6)] {
        let mut h = harness(ThemePreference::Light);
        let start = center_of(&h, "text-1");
        // qr-1 ends at 9.5 mm; move text-1's left edge from 11 to 9.62.
        let mapping = h.state().editor.canvas.mapping.unwrap();
        let dx = (9.62 - 11.0) * mapping.points_per_mm() as f32;
        drag_with(&mut h, start, vec2(dx, 0.0), modifiers);
        let f = bounds_of(&h, "text-1");
        assert!((f.x - expect).abs() < 1e-9, "{modifiers:?}: {f:?}");
        assert_eq!(f.width, 37.0);
    }
}

#[test]
fn snap_guides_show_during_drag() {
    let mut h = harness(ThemePreference::Light);
    let start = center_of(&h, "text-1");
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let dx = (9.62 - 11.0) * mapping.points_per_mm() as f32;
    h.hover_at(start);
    h.run();
    h.drag_at(start);
    h.run();
    for i in 1..=4 {
        h.hover_at(start + vec2(dx * i as f32 / 4.0, 0.0));
        h.run();
    }
    let guides = h.state().editor.canvas.guides().cloned().unwrap();
    assert!(guides.xs.contains(&9.5), "{guides:?}");
    h.drop_at(start + vec2(dx, 0.0));
    h.run();
    assert!(h.state().editor.canvas.guides().is_none());
}

/// Returns a new 12 mm document with two rectangles side by side.
fn two_rects() -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, ThemePreference::Light);
    let rect = |x: f64| {
        add_element(
            ElementKind::Frame(FrameProps::rectangle()),
            [x, 2.0, 8.0, 5.0],
        )
    };
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![set_length(60.0), rect(5.0), rect(20.0), rect(40.0),]));
    editor.view.fit_pending = true;
    h.run();
    h
}

#[test]
fn rubber_band_selects_touched_elements() {
    let mut h = two_rects();
    let from = screen_of(&h, 2.0, -1.0);
    let to = screen_of(&h, 23.0, 4.0);
    drag(&mut h, from, to - from);
    assert_eq!(h.state().editor.selection, ["frame-1", "frame-2"]);
    // Shift adds to the selection.
    let from = screen_of(&h, 38.0, 8.0);
    let to = screen_of(&h, 41.0, 6.0);
    drag_with(&mut h, from, to - from, Modifiers::SHIFT);
    assert_eq!(
        h.state().editor.selection,
        ["frame-1", "frame-2", "frame-3"]
    );
    assert_eq!(undo_len(&h), 1, "selection is no undo step");
}

#[test]
fn rotate_keys_and_toolbar() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    let before = bounds_of(&h, "text-1");
    h.key_press(egui::Key::R);
    h.run();
    let f = bounds_of(&h, "text-1");
    assert_eq!((f.width, f.height), (before.height, before.width));
    assert_eq!(rotation_of(&h, "text-1"), Rotation::R90);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::R);
    h.run();
    assert_eq!(bounds_of(&h, "text-1"), before);
    assert_eq!(rotation_of(&h, "text-1"), Rotation::R0);
    h.get_all_by_label("Rotate left (Shift+R)")
        .next()
        .unwrap()
        .click();
    h.run();
    assert_eq!(rotation_of(&h, "text-1"), Rotation::R270);
    assert_eq!(undo_len(&h), 3);
}

#[test]
fn z_order_actions() {
    let mut h = harness(ThemePreference::Light);
    h.state_mut().editor.selection = vec!["rect-1".to_owned()];
    h.run();
    // Toolbar first, inspector second.
    h.get_all_by_label("Bring to front (Ctrl+Shift+])")
        .next()
        .unwrap()
        .click();
    h.run();
    assert_eq!(element_ids(&h), ["qr-1", "text-1", "rect-1"]);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::OpenBracket);
    h.run();
    assert_eq!(element_ids(&h), ["qr-1", "rect-1", "text-1"]);
    h.key_press_modifiers(
        Modifiers::COMMAND | Modifiers::SHIFT,
        egui::Key::OpenBracket,
    );
    h.run();
    assert_eq!(element_ids(&h), ["rect-1", "qr-1", "text-1"]);
    assert_eq!(undo_len(&h), 3, "one step per action");
}

#[test]
fn duplicate_offsets_and_selects() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "qr-1");
    click(&mut h, pos, Modifiers::NONE);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::D);
    h.run();
    assert_eq!(element_ids(&h), ["rect-1", "qr-1", "qr-2", "text-1"]);
    assert_eq!(h.state().editor.selection, ["qr-2"]);
    let f = bounds_of(&h, "qr-2");
    assert_eq!((f.x, f.y), (1.5, 1.4));
    assert_eq!(undo_len(&h), 1);
}

#[test]
fn copy_paste_and_select_all() {
    let mut h = harness(ThemePreference::Light);
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    h.event(egui::Event::Copy);
    h.run();
    let copied = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        });
    let text = copied
        .or_else(|| h.state().editor.clipboard.text.clone())
        .expect("copied text");
    assert!(text.contains("stripsmith/elements"), "{text}");
    h.event(egui::Event::Paste(text.clone()));
    h.run();
    assert_eq!(h.state().editor.selection, ["text-2"]);
    let (a, b) = (bounds_of(&h, "text-1"), bounds_of(&h, "text-2"));
    assert!((b.x - a.x - 1.0).abs() < 1e-9 && (b.y - a.y - 1.0).abs() < 1e-9);
    h.event(egui::Event::Paste(text));
    h.run();
    assert!((bounds_of(&h, "text-3").x - (a.x + 2.0)).abs() < 1e-9);
    // Text that is not clipboard JSON adds nothing.
    h.event(egui::Event::Paste("hello".to_owned()));
    h.run();
    assert_eq!(element_ids(&h).len(), 5);

    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    assert_eq!(h.state().editor.selection.len(), 5);
}

/// Returns a new 12 mm document with `group-1` at (10, 1) holding
/// `rect-1` at (2, 1) relative, (12, 2) on the label.
fn nested() -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, ThemePreference::Light);
    let group = free(
        "group-1",
        [10.0, 1.0, 20.0, 6.0],
        ElementKind::Frame(FrameProps {
            stroke: Some(Stroke::new(0.3)),
            ..FrameProps::container(Arrangement::Free {
                children: vec![rect("rect-1", [2.0, 1.0, 5.0, 3.0])],
            })
        }),
    );
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![
        set_length(60.0),
        Command::InsertElement {
            parent: None,
            index: None,
            element: Element::Free(group),
        },
    ]));
    editor.view.fit_pending = true;
    h.run();
    h
}

/// Nested elements are hit at their position on the label, and dragging
/// one moves its stored, relative position by the drag's delta.
#[test]
fn nested_elements_select_and_drag() {
    let mut h = nested();
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let mm = mapping.points_per_mm() as f32;
    let child = screen_of(&h, 14.5, 3.5);
    // The first click selects the group, the second its child.
    click(&mut h, child, Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["group-1"]);
    click(&mut h, child, Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["rect-1"]);
    drag_with(&mut h, child, vec2(5.0 * mm, 0.0), Modifiers::ALT);
    assert_eq!(position_of(&h, "rect-1"), Point::new(7.0, 1.0));
    assert_eq!(bounds_of(&h, "group-1"), Bounds::new(10.0, 1.0, 20.0, 6.0));

    // The group's blank area hits the group; its children move with it.
    let blank = screen_of(&h, 26.0, 5.5);
    click(&mut h, blank, Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["group-1"]);
    drag_with(&mut h, blank, vec2(2.0 * mm, 0.0), Modifiers::ALT);
    assert_eq!(bounds_of(&h, "group-1").x, 12.0);
    assert_eq!(position_of(&h, "rect-1").x, 7.0);

    // Arrow keys nudge a group with a selected child once.
    h.state_mut().editor.selection = vec!["rect-1".to_owned(), "group-1".to_owned()];
    h.key_press(egui::Key::ArrowRight);
    h.run();
    assert_eq!(bounds_of(&h, "group-1").x, 12.1);
    assert_eq!(position_of(&h, "rect-1").x, 7.0);

    // Frames do not rotate; the key leaves them unchanged.
    h.state_mut().editor.selection = vec!["group-1".to_owned()];
    h.key_press(egui::Key::R);
    h.run();
    assert_eq!(rotation_of(&h, "group-1"), Rotation::R0);
    assert_eq!(bounds_of(&h, "group-1"), Bounds::new(12.1, 1.0, 20.0, 6.0));

    // Copy and paste keeps the children, with fresh ids.
    h.event(egui::Event::Copy);
    h.run();
    let text = h.state().editor.clipboard.text.clone().expect("copied");
    h.event(egui::Event::Paste(text));
    h.run();
    assert_eq!(h.state().editor.selection, ["frame-1"]);
    let pasted = h
        .state()
        .editor
        .template()
        .element("frame-1")
        .unwrap()
        .to_element();
    let child = pasted.as_ref().children().get(0).unwrap();
    assert_eq!(child.id(), "frame-2");
    assert_eq!(child.position(), Some(position_of(&h, "rect-1")));
    assert_eq!(
        child.size(),
        h.state()
            .editor
            .template()
            .element("rect-1")
            .unwrap()
            .size()
    );

    // Deleting a frame together with its child is one step.
    let steps = undo_len(&h);
    h.state_mut().editor.selection = vec!["frame-2".to_owned(), "frame-1".to_owned()];
    h.key_press(egui::Key::Delete);
    h.run();
    assert!(h.state().editor.template().element("frame-1").is_none());
    assert_eq!(undo_len(&h), steps + 1);
}

#[test]
fn field_rename_updates_placeholders_in_one_step() {
    let mut h = harness(ThemePreference::Light);
    // A double-click on the row of the first field edits its name inline.
    double_click_field(&mut h, "name");
    let id = h
        .get_by_role_and_label(egui::accesskit::Role::TextInput, "Field name")
        .accesskit_node()
        .id();
    assert!(h.get_by(|n| n.id() == id).accesskit_node().is_focused());
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by(|n| n.id() == id).type_text("person");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.state().editor.inspector.rename.is_some(), "prompt open");
    h.get_by_label("Update placeholders").click();
    h.run();

    let t = h.state().editor.template().clone();
    assert_eq!(t.fields[0].name, "person");
    let strings: Vec<String> = t
        .elements
        .iter()
        .flat_map(|e| e.node.kind.template_strings())
        .map(|(_, s)| s.to_owned())
        .collect();
    assert_eq!(strings, ["{{ person }}", "{{ person }}"]);
    assert_eq!(undo_len(&h), 1);
    assert_eq!(h.state().editor.preview.error, None);

    h.state_mut().editor.undo();
    h.run();
    let t = h.state().editor.template();
    assert_eq!(t.fields[0].name, "name");
    assert_eq!(
        t.element("text-1").unwrap().kind().template_strings()[0].1,
        "{{ name }}"
    );
}

#[test]
fn field_add_and_remove() {
    let mut h = harness(ThemePreference::Light);
    h.get_by_label_contains("Add field").click();
    h.run();
    let t = h.state().editor.template();
    assert_eq!(t.fields[1].name, "field_1");
    assert_eq!(t.fields[1].when_missing, WhenMissing::Empty);
    h.get_by_label("Remove field `field_1`").scroll_to_me();
    h.run();
    h.get_by_label("Remove field `field_1`").click();
    h.run();
    assert_eq!(h.state().editor.template().fields.len(), 1);
}

fn snapshot_selected(theme: ThemePreference, id: &str, name: &str) {
    let mut h = harness(theme);
    h.state_mut().editor.selection = vec![id.to_owned()];
    h.remove_cursor();
    h.run();
    common::snapshot(&mut h, name);
}

#[test]
fn snapshot_qr_inspector_light() {
    snapshot_selected(ThemePreference::Light, "qr-1", "inspector_qr_light");
}

#[test]
fn snapshot_qr_inspector_dark() {
    snapshot_selected(ThemePreference::Dark, "qr-1", "inspector_qr_dark");
}

#[test]
fn snapshot_rect_inspector_dark() {
    snapshot_selected(ThemePreference::Dark, "rect-1", "inspector_rect_dark");
}

#[test]
fn heat_shrink_media_switches_to_tube_widths() {
    let mut h = harness(ThemePreference::Light);
    combo(&h, "Tape type").click();
    h.run();
    h.get_by_label("Heat-shrink 2:1").click();
    h.run();
    let tape = tape_of(&h);
    let editor = &h.state().editor;
    let profile = editor.profile().unwrap();
    assert_eq!(tape.common.material.r#type, MaterialType::HeatShrink);
    assert!(
        profile.tape_for(&tape.cassette()).is_some(),
        "tube width {} mm",
        tape.size
    );
    assert!(editor.canvas.mapping.is_some(), "canvas laid out");
    assert!(
        editor.toasts.errors().is_empty(),
        "{:?}",
        editor.toasts.errors()
    );
    assert_eq!(undo_len(&h), 1);
    // The width list now offers the catalogue's tube sizes only.
    combo(&h, "Tape width").click();
    h.run();
    let products = stripsmith_model::builtin_products();
    let tubes: Vec<f64> = products
        .iter()
        .filter(|p| p.media == MaterialType::HeatShrink)
        .map(|p| p.width_mm)
        .collect();
    assert!(!tubes.is_empty());
    for w in &tubes {
        h.get_by_label(&format!("{w} mm"));
    }
    assert!(h.query_by_label("12 mm").is_none());
}

/// The resolution dropdown sets the media's `resolution` as one undo step;
/// the canvas lays out the pin table of that resolution.
#[test]
fn resolution_dropdown_sets_dpi() {
    let mut h = harness(ThemePreference::Light);
    let pins = |h: &Harness<'_, StripsmithApp>| {
        let layout = &h.state().editor.canvas.mapping.as_ref().unwrap().layout;
        (
            (layout.px_per_mm * 25.4).round() as u32,
            layout.printable_px,
        )
    };
    assert_eq!(h.state().editor.template().media.resolution(), 180);
    assert_eq!(pins(&h), (180, 70.0));
    combo(&h, "Resolution").click();
    h.run();
    h.get_by_label("360 dpi").click();
    h.run();
    assert_eq!(h.state().editor.template().media.resolution(), 360);
    assert_eq!(undo_len(&h), 1);
    // 12 mm TZe: 70 pins at 180 dpi, 150 pins at 360 dpi.
    assert_eq!(pins(&h), (360, 150.0));
    let last = {
        let e = &h.state().editor;
        e.ws()
            .document(&e.doc)
            .unwrap()
            .document
            .undo
            .last()
            .cloned()
    };
    // Undo restores the media at 180 dpi.
    let last = format!("{last:?}");
    assert!(
        last.contains("SetMedia") && last.contains("resolution: 180"),
        "{last}"
    );
}

/// Returns a new 12 mm document with top-level text `text-1` "Hello" at
/// (5, 1) and frame `group-1` at (30, 1) holding text `text-2` "Inner".
fn texts() -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, ThemePreference::Light);
    let text = |id: &str, b: [f64; 4], content: &str| {
        free(
            id,
            b,
            ElementKind::Text(TextProps {
                content: content.into(),
                ..TextProps::default()
            }),
        )
    };
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![
        set_length(60.0),
        Command::InsertElement {
            parent: None,
            index: None,
            element: Element::Free(text("text-1", [5.0, 1.0, 20.0, 6.0], "Hello")),
        },
        Command::InsertElement {
            parent: None,
            index: None,
            element: Element::Free(group(
                "group-1",
                [30.0, 1.0, 20.0, 6.0],
                vec![text("text-2", [1.0, 1.0, 15.0, 4.0], "Inner")],
            )),
        },
    ]));
    editor.view.fit_pending = true;
    h.run();
    h
}

/// Clicks twice at `pos` within egui's double-click delay.
fn double_click(h: &mut Harness<'_, StripsmithApp>, pos: egui::Pos2) {
    // A harness step advances the clock by a second.
    h.ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 1.5);
    h.hover_at(pos);
    h.run();
    for _ in 0..2 {
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.step();
    }
    h.run();
    h.ctx
        .options_mut(|o| o.input_options.max_double_click_delay = 0.3);
}

/// Returns the id and typed text of the canvas text session.
fn session(h: &Harness<'_, StripsmithApp>) -> Option<(String, String)> {
    h.state()
        .editor
        .canvas
        .text()
        .map(|s| (s.id.clone(), s.text.clone()))
}

fn content(h: &Harness<'_, StripsmithApp>, id: &str) -> String {
    match &h.state().editor.template().node(id).unwrap().kind {
        ElementKind::Text(t) => t.content.clone(),
        _ => panic!("text element {id}"),
    }
}

fn type_text(h: &mut Harness<'_, StripsmithApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run();
}

fn undo_label(h: &Harness<'_, StripsmithApp>) -> Option<String> {
    h.state().editor.info().undo_label
}

/// Selects text-1 with a click and opens its field with a double-click.
fn edit_hello(h: &mut Harness<'_, StripsmithApp>) {
    let pos = center_of(h, "text-1");
    click(h, pos, Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["text-1"]);
    double_click(h, pos);
    let shown = content(h, "text-1");
    assert_eq!(session(h), Some(("text-1".into(), shown)));
}

#[test]
fn double_click_on_selected_text_edits_it_on_the_canvas() {
    let mut h = texts();
    edit_hello(&mut h);
    let field = h.get_by_label(stripsmith_gui::canvas_text::FIELD_LABEL);
    assert!(field.accesskit_node().is_focused());
    // The field sits below the element's box.
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let below = mapping.bounds_rect(&bounds_of(&h, "text-1")).bottom();
    let field_top = field.rect().min.y;
    assert!(field_top >= below, "{field_top} vs {below}");

    let steps = undo_len(&h);
    // The live gate compares the measured render time with LIVE_LIMIT_MS,
    // on either side of it in debug builds; pin the measurement.
    h.state_mut().editor.preview.render_ms = Some(0.0);
    // All text is selected on open; typing replaces it.
    type_text(&mut h, "World");
    assert_eq!(session(&h), Some(("text-1".into(), "World".into())));
    assert!(
        h.state().editor.live.is_showing(),
        "live render of typed text"
    );
    assert_eq!(content(&h, "text-1"), "Hello");
    assert_eq!(undo_len(&h), steps);

    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(session(&h), None);
    assert_eq!(content(&h, "text-1"), "World");
    assert_eq!(undo_len(&h), steps + 1);
    assert_eq!(undo_label(&h).as_deref(), Some("Edit text"));
    assert!(!h.state().editor.live.is_showing());
    // Enter ended the session only; it did not open it again.
    assert_eq!(h.state().editor.selection, ["text-1"]);
}

#[test]
fn shift_enter_inserts_a_line_break() {
    let mut h = texts();
    edit_hello(&mut h);
    type_text(&mut h, "a");
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::Enter);
    h.run();
    type_text(&mut h, "b");
    assert_eq!(session(&h), Some(("text-1".into(), "a\nb".into())));
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(content(&h, "text-1"), "a\nb");
}

#[test]
fn escape_restores_the_text_without_an_undo_step() {
    let mut h = texts();
    let steps = undo_len(&h);
    edit_hello(&mut h);
    type_text(&mut h, "Gone");
    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(session(&h), None);
    assert_eq!(content(&h, "text-1"), "Hello");
    assert_eq!(undo_len(&h), steps);
    // The canvas did not also read Esc as "clear selection".
    assert_eq!(h.state().editor.selection, ["text-1"]);
}

#[test]
fn canvas_keys_do_not_act_while_editing() {
    let mut h = texts();
    let steps = undo_len(&h);
    edit_hello(&mut h);
    let before = bounds_of(&h, "text-1");
    for key in [egui::Key::Delete, egui::Key::ArrowRight, egui::Key::R] {
        h.key_press(key);
        h.run();
    }
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::Z);
    h.run();
    assert!(session(&h).is_some());
    assert_eq!(bounds_of(&h, "text-1"), before);
    assert_eq!(undo_len(&h), steps);
}

#[test]
fn click_outside_the_field_commits() {
    let mut h = texts();
    edit_hello(&mut h);
    type_text(&mut h, "Clicked");
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let empty = mapping.image_rect().right_bottom() + vec2(20.0, 20.0);
    click(&mut h, empty, Modifiers::NONE);
    assert_eq!(session(&h), None);
    assert_eq!(content(&h, "text-1"), "Clicked");
    assert_eq!(undo_label(&h).as_deref(), Some("Edit text"));
}

#[test]
fn double_click_on_a_frame_child_selects_it_without_editing() {
    let mut h = texts();
    let inner = center_of(&h, "text-2");
    // From nothing, the double-click goes one level into the frame.
    double_click(&mut h, inner);
    assert_eq!(h.state().editor.selection, ["text-2"]);
    assert_eq!(session(&h), None);
    // On the selected child it edits.
    double_click(&mut h, inner);
    assert_eq!(session(&h), Some(("text-2".into(), "Inner".into())));
}

#[test]
fn double_click_on_unselected_top_level_text_edits_it() {
    let mut h = texts();
    let pos = center_of(&h, "text-1");
    double_click(&mut h, pos);
    assert_eq!(h.state().editor.selection, ["text-1"]);
    assert_eq!(session(&h), Some(("text-1".into(), "Hello".into())));
}

#[test]
fn enter_opens_the_field_of_the_selected_text() {
    let mut h = texts();
    let pos = center_of(&h, "text-1");
    click(&mut h, pos, Modifiers::NONE);
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(session(&h), Some(("text-1".into(), "Hello".into())));
    // Unchanged text commits nothing.
    let steps = undo_len(&h);
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(session(&h), None);
    assert_eq!(undo_len(&h), steps);

    // Not with a frame selected.
    let frame = center_of(&h, "group-1");
    click(&mut h, frame, Modifiers::NONE);
    assert_eq!(h.state().editor.selection, ["group-1"]);
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(session(&h), None);
}

#[test]
fn outside_change_ends_the_session() {
    let mut h = texts();
    edit_hello(&mut h);
    type_text(&mut h, "Typed");
    // Another client (MCP) moves the element: the typed text commits.
    let steps = undo_len(&h);
    {
        let e = &h.state().editor;
        let mut ws = e.ws();
        ws.apply(
            &e.doc,
            vec![Command::SetPosition {
                id: "text-1".into(),
                position: Point::new(6.0, 1.0),
            }],
        )
        .unwrap();
    }
    h.run();
    assert_eq!(session(&h), None);
    assert_eq!(content(&h, "text-1"), "Typed");
    assert_eq!(position_of(&h, "text-1"), Point::new(6.0, 1.0));
    assert_eq!(undo_len(&h), steps + 2);

    // Another client removes the element: the session ends without a
    // command or an error.
    edit_hello(&mut h);
    type_text(&mut h, "Lost");
    {
        let e = &h.state().editor;
        let mut ws = e.ws();
        ws.apply(
            &e.doc,
            vec![Command::RemoveElement {
                id: "text-1".into(),
            }],
        )
        .unwrap();
    }
    let steps = undo_len(&h);
    h.run();
    assert_eq!(session(&h), None);
    assert_eq!(undo_len(&h), steps);
    assert!(h.state().editor.template().node("text-1").is_none());
}

#[test]
fn double_click_while_editing_commits_and_opens_again() {
    let mut h = texts();
    edit_hello(&mut h);
    type_text(&mut h, "One");
    let pos = center_of(&h, "text-1");
    double_click(&mut h, pos);
    assert_eq!(content(&h, "text-1"), "One");
    // The new session stays open, its field focused.
    h.run();
    assert_eq!(session(&h), Some(("text-1".into(), "One".into())));
    assert!(
        h.get_by_label(stripsmith_gui::canvas_text::FIELD_LABEL)
            .accesskit_node()
            .is_focused()
    );
    type_text(&mut h, "Two");
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(content(&h, "text-1"), "Two");
}
