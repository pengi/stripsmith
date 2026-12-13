//! Dynamic layout tests on egui_kittest: the auto layout and sizing
//! sections of the inspector, resolved bounds and length on the canvas,
//! and the canvas editing rules for auto-layout children and hug axes.

mod common;

use common::*;
use eframe::egui::{self, Modifiers, ThemePreference, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use stripsmith_app::Row;
use stripsmith_gui::StripsmithApp;
use stripsmith_model::{
    AutoLayout, BarcodeProps, Bounds, Color, Command, CrossAlign, Element, ElementKind, Field,
    FontRef, FontSize, FrameProps, ImageFit, ImageProps, Justify, LayoutDirection, QrProps,
    SizeMode, Sizing, TapeSpec, TextProps,
};

fn text(id: &str, field: &str, pt: f64, weight: u16, italic: bool) -> Element {
    let mut e = Element::new(
        id,
        Bounds::new(0.0, 0.0, 1.0, 1.0),
        ElementKind::Text(TextProps {
            content: format!("{{{{ {field} }}}}"),
            font: FontRef {
                weight,
                italic,
                ..FontRef::default()
            },
            size: FontSize::Points { pt },
            ..TextProps::default()
        }),
    );
    e.sizing = Sizing::hug();
    e
}

fn group(id: &str, name: &str, y: f64, layout: AutoLayout, children: Vec<Element>) -> Element {
    let mut e = Element::new(
        id,
        Bounds::new(0.0, y, 1.0, 1.0),
        ElementKind::Frame(FrameProps {
            layout: Some(layout),
            ..FrameProps::default()
        }),
    );
    e.name = Some(name.into());
    e.sizing = Sizing::hug();
    e.children = children;
    e
}

fn row(room: &str, rack: &str, shelf: &str) -> Row {
    serde_json::from_value(json!({ "room": room, "rack": rack, "shelf": shelf })).unwrap()
}

/// Returns a new document on 24 mm tape with automatic length: stack
/// `group-1` "Lines" (vertical, gap 0.4) holds the room `text-1` (bold
/// 20 pt) above row `group-2` "Location" (horizontal, gap 1.4, baseline) of
/// rack `text-2` (italic 14 pt) and shelf `text-3` (14 pt); all hug.
fn case_f(theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness_with(None, theme);
    let location = group(
        "group-2",
        "Location",
        0.0,
        AutoLayout {
            gap_mm: 1.4,
            align: CrossAlign::Baseline,
            ..AutoLayout::default()
        },
        vec![
            text("text-2", "rack", 14.0, 400, true),
            text("text-3", "shelf", 14.0, 400, false),
        ],
    );
    let lines = group(
        "group-1",
        "Lines",
        1.5,
        AutoLayout {
            direction: LayoutDirection::Vertical,
            gap_mm: 0.4,
            ..AutoLayout::default()
        },
        vec![text("text-1", "room", 20.0, 700, false), location],
    );
    let mut commands = vec![Command::SetTape {
        tape: TapeSpec::laminated(24.0, Color::White, Color::Black),
    }];
    for (name, default) in [
        ("room", "Lab 3"),
        ("rack", "Cabinet A"),
        ("shelf", "Shelf 12, top"),
    ] {
        commands.push(Command::AddField {
            field: Field {
                default: Some(default.into()),
                ..Field::new(name)
            },
            index: None,
        });
    }
    commands.push(Command::InsertElement {
        parent: None,
        index: None,
        element: lines,
    });
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(commands));
    editor
        .data
        .set_rows(vec![row("Lab 3", "Cabinet A", "Shelf 12, top")]);
    editor.view.fit_pending = true;
    h.run();
    h
}

fn element(h: &Harness<'_, StripsmithApp>, id: &str) -> Element {
    h.state().editor.template().element(id).unwrap().clone()
}

fn layout_of(h: &Harness<'_, StripsmithApp>, id: &str) -> Option<AutoLayout> {
    element(h, id).auto_layout().cloned()
}

/// Returns the bounds of `id` as the canvas shows it.
fn shown(h: &Harness<'_, StripsmithApp>, id: &str) -> Bounds {
    h.state().editor.bounds(id).unwrap()
}

fn select(h: &mut Harness<'_, StripsmithApp>, id: &str) {
    h.state_mut().editor.selection = vec![id.to_owned()];
    h.run();
}

fn is_disabled(h: &Harness<'_, StripsmithApp>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_disabled()
}

fn undo(h: &mut Harness<'_, StripsmithApp>) {
    h.state_mut().editor.undo();
    h.run();
}

#[test]
fn auto_layout_section_edits_through_update_element() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "group-2");
    let steps = undo_len(&h);

    // A column has no baselines: the alignment falls back to start.
    choose(&mut h, "Direction", "Vertical");
    let l = layout_of(&h, "group-2").unwrap();
    assert_eq!(
        (l.direction, l.align),
        (LayoutDirection::Vertical, CrossAlign::Start)
    );
    assert!(is_disabled(&h, "Align baselines"));
    assert_eq!(undo_len(&h), steps + 1);
    undo(&mut h);
    let l = layout_of(&h, "group-2").unwrap();
    assert_eq!(
        (l.direction, l.align),
        (LayoutDirection::Horizontal, CrossAlign::Baseline)
    );

    h.get_by_label("Align middle").click();
    h.run();
    assert_eq!(layout_of(&h, "group-2").unwrap().align, CrossAlign::Center);
    assert_eq!(undo_len(&h), steps + 1);
    undo(&mut h);
    assert_eq!(
        layout_of(&h, "group-2").unwrap().align,
        CrossAlign::Baseline
    );

    // Dragging the gap field is one step.
    let rect = h
        .get_all_by_label("Gap")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::SpinButton)
        .expect("gap field")
        .rect();
    let row_w = shown(&h, "group-2").w;
    drag(&mut h, rect.center(), vec2(30.0, 0.0));
    let gap = layout_of(&h, "group-2").unwrap().gap_mm;
    assert!(gap > 1.4, "{gap}");
    assert_eq!(undo_len(&h), steps + 1);
    assert!(
        (shown(&h, "group-2").w - (row_w + gap - 1.4)).abs() < 0.01,
        "the row grows by the gap"
    );
    undo(&mut h);
    assert_eq!(layout_of(&h, "group-2").unwrap().gap_mm, 1.4);

    choose(&mut h, "Direction", "Off");
    assert_eq!(layout_of(&h, "group-2"), None);
    choose(&mut h, "Direction", "Horizontal");
    assert_eq!(
        layout_of(&h, "group-2").unwrap().direction,
        LayoutDirection::Horizontal
    );
    assert_eq!(undo_len(&h), steps + 2);
    let editor = &h.state().editor;
    assert!(
        editor.toasts.errors().is_empty(),
        "{:?}",
        editor.toasts.errors()
    );
}

#[test]
fn space_between_is_a_justify_option() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "group-2");
    let mut e = element(&h, "group-2");
    e.bounds.w = 80.0;
    assert!(h.state_mut().editor.apply(vec![
        Command::SetSizing {
            id: "group-2".into(),
            sizing: Sizing {
                height: Sizing::hug().height,
                ..Sizing::default()
            },
        },
        Command::SetBounds {
            id: "group-2".into(),
            bounds: e.bounds,
        },
    ]));
    h.run();
    h.get_by_label("Space between").click();
    h.run();
    assert_eq!(
        layout_of(&h, "group-2").unwrap().justify,
        Justify::SpaceBetween
    );
    h.get_by_label("Justify start").click();
    h.run();
    assert_eq!(layout_of(&h, "group-2").unwrap().justify, Justify::Start);
}

#[test]
fn justify_needs_free_space_along_the_direction() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "group-2");
    // The row hugs its children: no free space.
    for label in [
        "Justify start",
        "Justify centre",
        "Justify end",
        "Space between",
    ] {
        assert!(is_disabled(&h, label), "{label}");
    }
    let mut e = element(&h, "group-2");
    e.bounds.w = 80.0;
    assert!(h.state_mut().editor.apply(vec![
        Command::SetSizing {
            id: "group-2".into(),
            sizing: Sizing {
                height: Sizing::hug().height,
                ..Sizing::default()
            },
        },
        Command::SetBounds {
            id: "group-2".into(),
            bounds: e.bounds,
        },
    ]));
    h.run();
    assert!(!is_disabled(&h, "Justify end"));
    h.get_by_label("Justify end").click();
    h.run();
    assert_eq!(layout_of(&h, "group-2").unwrap().justify, Justify::End);
}

/// Returns whether a widget of role `role` is labelled `label`.
fn has(h: &Harness<'_, StripsmithApp>, label: &str, role: egui::accesskit::Role) -> bool {
    h.query_all_by_label(label)
        .any(|n| n.accesskit_node().role() == role)
}

fn has_field(h: &Harness<'_, StripsmithApp>, label: &str) -> bool {
    has(h, label, egui::accesskit::Role::SpinButton)
}

/// The table has a Width and a Height column; each axis shows only the
/// fields of its mode, and Fixed takes the shown size in one step.
#[test]
fn size_modes_show_their_fields_and_fixed_keeps_the_shown_size() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-1");
    assert!(has(&h, "Width", egui::accesskit::Role::Label));
    assert!(has(&h, "Height", egui::accesskit::Role::Label));
    let before = shown(&h, "text-1");
    let steps = undo_len(&h);

    // Hug: the shown size, read-only, with the limits.
    for (axis, v) in [("width", before.w), ("height", before.h)] {
        h.get_by_label(&format!("= {v:.1} mm"));
        assert!(has_field(&h, &format!("Min {axis}")), "{axis}");
        assert!(has_field(&h, &format!("Max {axis}")), "{axis}");
    }
    assert!(!has_field(&h, "Width") && !has_field(&h, "Height"));

    choose(&mut h, "Width mode", "Fixed");
    let e = element(&h, "text-1");
    assert_eq!(
        (e.sizing.width.mode, e.sizing.height.mode),
        (SizeMode::Fixed, SizeMode::Hug)
    );
    assert!(
        (e.bounds.w - before.w).abs() < 1e-6,
        "{:?} {before:?}",
        e.bounds
    );
    assert!((shown(&h, "text-1").w - before.w).abs() < 1e-6);
    assert_eq!(undo_len(&h), steps + 1);
    // Fixed: the size, no limits.
    let width = h
        .get_all_by_label("Width")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::SpinButton)
        .expect("width field");
    assert!((width.accesskit_node().numeric_value().unwrap() - before.w).abs() < 1e-6);
    assert!(!has_field(&h, "Min width") && !has_field(&h, "Max width"));
    assert!(has_field(&h, "Min height"));

    choose(&mut h, "Width mode", "Fill");
    assert_eq!(element(&h, "text-1").sizing.width.mode, SizeMode::Fill);
    assert_eq!(undo_len(&h), steps + 2);
    undo(&mut h);
    undo(&mut h);
    let e = element(&h, "text-1");
    assert_eq!(e.sizing, Sizing::hug());
    assert_eq!(e.bounds, Bounds::new(0.0, 0.0, 1.0, 1.0));

    // Fill needs an auto-layout parent; the stack is top-level.
    select(&mut h, "group-1");
    assert!(option_disabled(&mut h, "Width mode", "Fill"));
    assert!(!option_disabled(&mut h, "Width mode", "Hug content"));
}

/// An auto-layout child names the frame that places it instead of
/// showing a position; the button beside it selects the frame.
#[test]
fn placed_child_names_its_frame_and_selects_it() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-2");
    h.get_by_label("Placed by Location");
    assert!(!has_field(&h, "Position x") && !has_field(&h, "Position y"));
    h.get_by_label("Select frame `Location`").click();
    h.run();
    assert_eq!(selection(&h), ["group-2"]);
    h.get_by_label("Placed by Lines");

    select(&mut h, "group-1");
    assert!(h.query_by_label_contains("Placed by").is_none());
    assert!(has_field(&h, "Position x") && has_field(&h, "Position y"));
}

/// Frames do not rotate: they show no Rotation row.
#[test]
fn frames_show_no_rotation() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-1");
    assert!(has_combo(&h, "Rotation"));
    select(&mut h, "group-1");
    assert!(h.query_by_label("Rotation").is_none());
}

fn has_combo(h: &Harness<'_, StripsmithApp>, label: &str) -> bool {
    h.query_all_by_label(label)
        .any(|n| n.accesskit_node().role() == egui::accesskit::Role::ComboBox)
}

fn add(h: &mut Harness<'_, StripsmithApp>, id: &str, kind: ElementKind) {
    let cmd = Command::AddElement {
        kind,
        bounds: Bounds::new(40.0, 1.0, 10.0, 10.0),
        name: None,
        id: Some(id.to_owned()),
        index: None,
        parent: None,
    };
    assert!(h.state_mut().editor.apply(vec![cmd]));
    h.run();
}

/// The Content row shows the modes and options of each kind; the Font
/// section has no size of its own.
#[test]
fn content_row_follows_the_kind() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-1");
    assert!(!option_disabled(&mut h, "Content mode", "Fit box"));
    assert!(has_field(&h, "Font size"));
    assert!(!has_combo(&h, "Size"), "Font has no Size choice");

    add(
        &mut h,
        "qr-1",
        ElementKind::Qr(QrProps {
            data: "x".into(),
            ..QrProps::default()
        }),
    );
    select(&mut h, "qr-1");
    assert!(!option_disabled(&mut h, "Content mode", "Fixed"));
    assert!(!has_combo(&h, "Module size"));
    h.get_by_label_contains("per module");
    assert!(has_combo(&h, "Rotation"));

    add(&mut h, "image-1", ElementKind::Image(ImageProps::default()));
    select(&mut h, "image-1");
    assert!(!has_combo(&h, "Content mode"));
    assert!(option_disabled(&mut h, "Width mode", "Hug content"));
    let steps = undo_len(&h);
    choose(&mut h, "Image fit", "Cover");
    match element(&h, "image-1").kind {
        ElementKind::Image(i) => assert_eq!(i.fit, ImageFit::Cover),
        other => panic!("{other:?}"),
    }
    assert_eq!(undo_len(&h), steps + 1);
    assert!(!has_combo(&h, "Fit"), "the Image section has no fit");

    add(
        &mut h,
        "barcode-1",
        ElementKind::Barcode(BarcodeProps::default()),
    );
    select(&mut h, "barcode-1");
    assert!(!has_combo(&h, "Content mode") && !has_combo(&h, "Image fit"));
    assert!(option_disabled(&mut h, "Width mode", "Hug content"));
}

#[test]
fn content_font_size_edits_the_text_size() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-1");
    let steps = undo_len(&h);
    let rect = h
        .get_all_by_label("Font size")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::SpinButton)
        .expect("font size field")
        .rect();
    drag(&mut h, rect.center(), vec2(20.0, 0.0));
    match text_size(&h, "text-1") {
        FontSize::Points { pt } => assert!(pt > 20.0, "{pt}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(undo_len(&h), steps + 1);
}

fn text_size(h: &Harness<'_, StripsmithApp>, id: &str) -> FontSize {
    match element(h, id).kind {
        ElementKind::Text(t) => t.size,
        other => panic!("{other:?}"),
    }
}

/// Hug content on a fit-box text switches Content to Fixed at the fitted
/// point size and hugs in one step.
#[test]
fn hug_on_fit_box_text_switches_content_to_fixed_in_one_step() {
    let mut h = case_f(ThemePreference::Light);
    let mut props = serde_json::Map::new();
    props.insert(
        "size".into(),
        json!({ "mode": "fit_frame", "max_pt": 40.0 }),
    );
    let mut fixed = element(&h, "text-1");
    fixed.bounds.w = 30.0;
    fixed.bounds.h = 6.0;
    assert!(h.state_mut().editor.apply(vec![
        Command::SetSizing {
            id: "text-1".into(),
            sizing: Sizing::default(),
        },
        Command::SetBounds {
            id: "text-1".into(),
            bounds: fixed.bounds,
        },
        Command::UpdateElement {
            id: "text-1".into(),
            properties: props,
        },
    ]));
    select(&mut h, "text-1");
    let fitted = match &h.state().editor.preview.facts_of("text-1").unwrap().kind {
        stripsmith_app::FactsKind::Text(f) => (f.size_pt * 10.0).round() / 10.0,
        other => panic!("{other:?}"),
    };
    assert!(fitted < 40.0, "{fitted}");
    assert!(!option_disabled(&mut h, "Width mode", "Hug content"));
    let steps = undo_len(&h);

    choose(&mut h, "Width mode", "Hug content");
    assert_eq!(text_size(&h, "text-1"), FontSize::Points { pt: fitted });
    let s = element(&h, "text-1").sizing;
    assert_eq!(
        (s.width.mode, s.height.mode),
        (SizeMode::Hug, SizeMode::Fixed)
    );
    assert_eq!(undo_len(&h), steps + 1);
    // The Content row shows the new size.
    assert!(has_field(&h, "Font size"));
    assert!(h.query_by_label("Max size").is_none());

    undo(&mut h);
    assert_eq!(text_size(&h, "text-1"), FontSize::FitFrame { max_pt: 40.0 });
    assert_eq!(element(&h, "text-1").sizing, Sizing::default());
}

#[test]
fn fit_box_on_hugging_text_fixes_the_shown_size() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-1");
    let before = shown(&h, "text-1");
    let steps = undo_len(&h);

    choose(&mut h, "Content mode", "Fit box");
    let e = element(&h, "text-1");
    assert_eq!(text_size(&h, "text-1"), FontSize::FitFrame { max_pt: 20.0 });
    assert_eq!(e.sizing, Sizing::default());
    assert!(
        (e.bounds.w - before.w).abs() < 1e-6,
        "{:?} {before:?}",
        e.bounds
    );
    assert!(
        (e.bounds.h - before.h).abs() < 1e-6,
        "{:?} {before:?}",
        e.bounds
    );
    let after = shown(&h, "text-1");
    assert!((after.w - before.w).abs() < 0.1, "{after:?} {before:?}");
    assert!((after.h - before.h).abs() < 0.1, "{after:?} {before:?}");
    assert_eq!(undo_len(&h), steps + 1);

    undo(&mut h);
    assert_eq!(element(&h, "text-1").sizing, Sizing::hug());
    assert_eq!(text_size(&h, "text-1"), FontSize::Points { pt: 20.0 });
}

/// Returns whether the inspector shows `text` as the "Current" label
/// length; the data panel's Length column shows the same text.
fn shows_current_length(h: &Harness<'_, StripsmithApp>, text: &str) -> bool {
    h.get_all_by_label(text)
        .any(|n| n.accesskit_node().label().as_deref() == Some("Current"))
}

#[test]
fn resolved_length_follows_the_shown_row() {
    let mut h = case_f(ThemePreference::Light);
    h.state_mut().editor.data.set_rows(vec![
        row("Lab 3", "Cabinet A", "Shelf 12, top"),
        row("Store", "R2", "S1"),
    ]);
    h.run();
    let length = |h: &Harness<'_, StripsmithApp>| h.state().editor.label_length_mm();
    let long = length(&h);
    // The stored bounds are 1 mm hints; the layout of the row decides.
    let stored = h.state().editor.template().label_length_mm();
    assert!(long > stored + 20.0, "{long} vs {stored}");
    assert!(shows_current_length(&h, &format!("{long:.1} mm")));
    let mapping = h.state().editor.canvas.mapping.unwrap();
    assert_eq!(mapping.layout.length_mm, long);

    h.state_mut().editor.data.selected = 1;
    h.run();
    let short = length(&h);
    assert!(short < long - 10.0, "{short} vs {long}");
    assert!(shows_current_length(&h, &format!("{short:.1} mm")));
    assert_eq!(
        h.state().editor.canvas.mapping.unwrap().layout.length_mm,
        short
    );
}

/// Returns the screen centre of `id` as the canvas shows it.
fn shown_center(h: &Harness<'_, StripsmithApp>, id: &str) -> egui::Pos2 {
    let mapping = h.state().editor.canvas.mapping.unwrap();
    mapping.bounds_rect(&shown(h, id)).center()
}

fn selection(h: &Harness<'_, StripsmithApp>) -> Vec<String> {
    h.state().editor.selection.clone()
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

#[test]
fn canvas_clicks_go_down_one_level_at_a_time() {
    let mut h = case_f(ThemePreference::Light);
    let rack = shown_center(&h, "text-2");
    let shelf = shown_center(&h, "text-3");
    let room = shown_center(&h, "text-1");

    // Hover outlines what a click would select.
    h.hover_at(rack);
    h.run();
    assert_eq!(
        h.state().editor.canvas.hover_target.as_deref(),
        Some("group-1")
    );

    click(&mut h, rack, Modifiers::NONE);
    assert_eq!(selection(&h), ["group-1"]);
    assert!(h.state().editor.context_groups().is_empty());
    click(&mut h, rack, Modifiers::NONE);
    assert_eq!(selection(&h), ["group-2"]);
    click(&mut h, rack, Modifiers::NONE);
    assert_eq!(selection(&h), ["text-2"]);
    assert_eq!(h.state().editor.context_groups(), ["group-1", "group-2"]);
    // Siblings stay at the level of the selection.
    h.hover_at(shelf);
    h.run();
    assert_eq!(
        h.state().editor.canvas.hover_target.as_deref(),
        Some("text-3")
    );
    click(&mut h, shelf, Modifiers::NONE);
    assert_eq!(selection(&h), ["text-3"]);
    // The room is a sibling of the row around the selection.
    click(&mut h, room, Modifiers::NONE);
    assert_eq!(selection(&h), ["text-1"]);
    assert_eq!(h.state().editor.context_groups(), ["group-1"]);

    // Shift adds by the same rule and removes selected content.
    click(&mut h, rack, Modifiers::SHIFT);
    assert_eq!(selection(&h), ["text-1", "group-2"]);
    click(&mut h, rack, Modifiers::SHIFT);
    assert_eq!(selection(&h), ["text-1"]);

    // Empty canvas clears.
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let empty = mapping.image_rect().right_bottom() + vec2(20.0, 20.0);
    click(&mut h, empty, Modifiers::NONE);
    assert!(selection(&h).is_empty());

    // Ctrl/Cmd selects the deepest element.
    click(&mut h, shelf, Modifiers::COMMAND);
    assert_eq!(selection(&h), ["text-3"]);
}

#[test]
fn canvas_double_click_goes_down_one_level() {
    let mut h = case_f(ThemePreference::Light);
    let rack = shown_center(&h, "text-2");
    // From nothing, a double-click enters the top-level group.
    double_click(&mut h, rack);
    assert_eq!(selection(&h), ["group-2"]);
    // From a selected group, one level down.
    double_click(&mut h, rack);
    assert_eq!(selection(&h), ["text-2"]);
}

#[test]
fn press_on_unselected_content_drags_the_group_a_click_selects() {
    let mut h = case_f(ThemePreference::Light);
    let mm = h.state().editor.canvas.mapping.unwrap().points_per_mm() as f32;
    let rack = shown_center(&h, "text-2");
    drag_with(&mut h, rack, vec2(4.0 * mm, 0.0), Modifiers::ALT);
    assert_eq!(selection(&h), ["group-1"]);
    let f = element(&h, "group-1").bounds;
    assert!((f.x - 4.0).abs() < 0.11, "{f:?}");
}

/// The Content row of an image: Fit box only, with the image fit. Text
/// in both modes shows in `editor_light` (Fit box) and
/// `nested_selection_context_light` (Fixed).
#[test]
fn snapshot_inspector_image_content_light() {
    let mut h = case_f(ThemePreference::Light);
    add(&mut h, "image-1", ElementKind::Image(ImageProps::default()));
    select(&mut h, "image-1");
    h.remove_cursor();
    h.run();
    snapshot(&mut h, "inspector_image_content_light");
}

#[test]
fn snapshot_nested_selection_context_light() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-2");
    h.remove_cursor();
    h.run();
    snapshot(&mut h, "nested_selection_context_light");
}

#[test]
fn auto_layout_child_does_not_drag_but_its_group_does() {
    let mut h = case_f(ThemePreference::Light);
    let mm = h.state().editor.canvas.mapping.unwrap().points_per_mm() as f32;
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let rack = mapping.bounds_rect(&shown(&h, "text-2")).center();
    click(&mut h, rack, Modifiers::COMMAND);
    assert_eq!(h.state().editor.selection, ["text-2"]);
    h.hover_at(rack + vec2(1.0, 0.0));
    h.run();
    assert_eq!(
        h.output().platform_output.cursor_icon,
        egui::CursorIcon::NotAllowed
    );
    let steps = undo_len(&h);
    let before = shown(&h, "text-2");
    drag_with(&mut h, rack, vec2(5.0 * mm, 2.0 * mm), Modifiers::ALT);
    assert_eq!(shown(&h, "text-2"), before);
    assert_eq!(
        element(&h, "text-2").bounds,
        Bounds::new(0.0, 0.0, 1.0, 1.0)
    );
    assert_eq!(undo_len(&h), steps);
    assert_eq!(h.state().editor.selection, ["text-2"]);
    assert!(h.state().editor.toasts.errors().is_empty());

    // A press inside the selected stack drags the stack.
    select(&mut h, "group-1");
    drag_with(&mut h, rack, vec2(5.0 * mm, 0.0), Modifiers::ALT);
    assert_eq!(h.state().editor.selection, ["group-1"]);
    let f = element(&h, "group-1").bounds;
    assert!((f.x - 5.0).abs() < 0.11 && f.y == 1.5, "{f:?}");
    assert_eq!(undo_len(&h), steps + 1);
    assert!((shown(&h, "text-2").x - (before.x + f.x)).abs() < 1e-6);
    // The children keep their stored hints.
    assert_eq!(
        element(&h, "text-2").bounds,
        Bounds::new(0.0, 0.0, 1.0, 1.0)
    );
}

#[test]
fn resizing_a_hug_axis_makes_it_fixed_in_one_step() {
    let mut h = case_f(ThemePreference::Light);
    select(&mut h, "text-3");
    let steps = undo_len(&h);
    let mapping = h.state().editor.canvas.mapping.unwrap();
    let before = shown(&h, "text-3");
    let right_mid = mapping.bounds_rect(&before).right_center();
    drag_with(
        &mut h,
        right_mid,
        vec2(4.0 * mapping.points_per_mm() as f32, 0.0),
        Modifiers::ALT,
    );
    let e = element(&h, "text-3");
    assert_eq!(
        (e.sizing.width.mode, e.sizing.height.mode),
        (SizeMode::Fixed, SizeMode::Hug)
    );
    assert!(
        (e.bounds.w - (before.w + 4.0)).abs() < 0.11,
        "{:?}",
        e.bounds
    );
    // The layout places the shelf: the stored position and height stay.
    assert_eq!((e.bounds.x, e.bounds.y, e.bounds.h), (0.0, 0.0, 1.0));
    assert_eq!(undo_len(&h), steps + 1);
    let after = shown(&h, "text-3");
    assert!((after.w - e.bounds.w).abs() < 1e-6 && after.x == before.x);

    undo(&mut h);
    let e = element(&h, "text-3");
    assert_eq!(e.sizing, Sizing::hug());
    assert_eq!(e.bounds, Bounds::new(0.0, 0.0, 1.0, 1.0));
}

fn snapshot_group(theme: ThemePreference, id: &str, name: &str) {
    let mut h = case_f(theme);
    if id == "group-1" {
        let mut props = serde_json::Map::new();
        props.insert(
            "layout".into(),
            json!({ "padding": { "left_mm": 1.0, "right_mm": 1.0, "top_mm": 0.6, "bottom_mm": 0.6 } }),
        );
        assert!(h.state_mut().editor.apply(vec![Command::UpdateElement {
            id: id.into(),
            properties: props,
        }]));
    }
    h.state_mut().editor.view.fit_pending = true;
    select(&mut h, id);
    h.remove_cursor();
    h.run();
    snapshot(&mut h, name);
}

#[test]
fn snapshot_auto_layout_row_light() {
    snapshot_group(ThemePreference::Light, "group-2", "auto_layout_row_light");
}

#[test]
fn snapshot_auto_layout_row_dark() {
    snapshot_group(ThemePreference::Dark, "group-2", "auto_layout_row_dark");
}

#[test]
fn snapshot_auto_layout_stack_light() {
    snapshot_group(ThemePreference::Light, "group-1", "auto_layout_stack_light");
}

#[test]
fn snapshot_auto_layout_stack_dark() {
    snapshot_group(ThemePreference::Dark, "group-1", "auto_layout_stack_dark");
}

/// A child of a free group shows its position on the label; an edit
/// stores it relative to the group.
#[test]
fn nested_position_shows_and_edits_label_coordinates() {
    let mut h = harness_with(None, ThemePreference::Light);
    let mut g = Element::new(
        "group-1",
        Bounds::new(10.0, 1.0, 20.0, 6.0),
        ElementKind::Frame(FrameProps::default()),
    );
    g.children.push(Element::new(
        "rect-1",
        Bounds::new(2.0, 1.0, 5.0, 3.0),
        ElementKind::Frame(FrameProps::rectangle()),
    ));
    assert!(h.state_mut().editor.apply(vec![Command::InsertElement {
        parent: None,
        index: None,
        element: g,
    }]));
    select(&mut h, "rect-1");
    let x = h
        .get_all_by_label("Position x")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::SpinButton)
        .expect("x field");
    assert_eq!(x.accesskit_node().numeric_value(), Some(12.0));
    x.focus();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by(|n| n.is_focused()).type_text("15");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(
        element(&h, "rect-1").bounds,
        Bounds::new(5.0, 1.0, 5.0, 3.0)
    );
}
