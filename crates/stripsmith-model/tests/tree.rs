//! Element tree: frames, sizing, tree commands with their inverses, layout
//! inference, tree helpers and validation of nested elements.

use serde_json::{Map, Value, json};
use stripsmith_model::*;

const SAMPLE: &str = include_str!("fixtures/sample.json");

fn sample() -> Template {
    serde_json::from_str(SAMPLE).expect("sample fixture parses")
}

fn to_json(t: &Template) -> Value {
    serde_json::to_value(t).unwrap()
}

fn props(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => panic!("expected object"),
    }
}

fn text(id: &str, content: &str, bounds: Bounds, pt: Option<f64>) -> Element {
    let mut props = TextProps {
        content: content.to_owned(),
        ..TextProps::default()
    };
    if let Some(pt) = pt {
        props.size = FontSize::Points { pt };
    }
    Element::new(id, bounds, ElementKind::Text(props))
}

fn group(id: &str, bounds: Bounds, layout: Option<AutoLayout>, children: Vec<Element>) -> Element {
    let mut g = Element::new(
        id,
        bounds,
        ElementKind::Frame(FrameProps {
            layout,
            ..FrameProps::default()
        }),
    );
    g.children = children;
    g
}

/// Sample plus `group-1` at a float-unfriendly origin holding `text-2` and
/// `text-3`, so re-basing bounds does not round-trip exactly.
fn grouped() -> Template {
    let mut t = sample();
    t.elements.push(group(
        "group-1",
        Bounds::new(20.1, 0.7, 20.0, 6.0),
        Some(AutoLayout::default()),
        vec![
            text(
                "text-2",
                "{{ name }}",
                Bounds::new(0.2, 0.1, 8.0, 4.0),
                Some(8.0),
            ),
            text("text-3", "b", Bounds::new(10.3, 0.1, 8.0, 4.0), None),
        ],
    ));
    t
}

/// Applies `cmd` to `original`, then the inverse, then the inverse of
/// that, and checks each state exactly. Returns the state after `cmd`.
fn check_inverts(original: &Template, cmd: &Command) -> Template {
    let mut t = original.clone();
    let inverse = cmd
        .apply(&mut t)
        .unwrap_or_else(|e| panic!("{}: {e}", cmd.op_name()));
    let after = t.clone();
    assert_ne!(
        to_json(&after),
        to_json(original),
        "{} changed nothing",
        cmd.op_name()
    );
    let redo = inverse.apply(&mut t).unwrap();
    assert_eq!(to_json(&t), to_json(original), "{} inverse", cmd.op_name());
    assert_eq!(t, *original, "{} inverse", cmd.op_name());
    redo.apply(&mut t).unwrap();
    assert_eq!(t, after, "{} redo", cmd.op_name());
    let wire: Command = serde_json::from_str(&serde_json::to_string(cmd).unwrap()).unwrap();
    assert_eq!(wire, *cmd);
    after
}

fn user_case() -> Template {
    let mut t = sample();
    t.elements = vec![
        text(
            "text-1",
            "room",
            Bounds::new(2.0, 0.5, 20.0, 4.0),
            Some(10.0),
        ),
        text("text-2", "rack", Bounds::new(2.0, 5.5, 8.0, 4.0), Some(8.0)),
        text(
            "text-3",
            "shelf",
            Bounds::new(12.3, 5.5, 9.0, 4.0),
            Some(8.0),
        ),
    ];
    t
}

fn tree_commands() -> Vec<Command> {
    vec![
        Command::AddElement {
            kind: ElementKind::Frame(FrameProps::default()),
            bounds: Bounds::new(0.1, 0.2, 3.0, 3.0),
            name: None,
            id: None,
            index: Some(1),
            parent: Some("group-1".into()),
        },
        Command::InsertElement {
            parent: None,
            index: Some(0),
            element: group(
                "group-9",
                Bounds::new(1.0, 1.0, 5.0, 5.0),
                None,
                vec![text("text-9", "x", Bounds::new(0.0, 0.0, 2.0, 2.0), None)],
            ),
        },
        Command::RemoveElement {
            id: "group-1".into(),
        },
        Command::RemoveElement {
            id: "text-3".into(),
        },
        Command::DuplicateElement {
            id: "group-1".into(),
            new_id: None,
            dx_mm: 0.1,
            dy_mm: 0.2,
        },
        Command::SetBounds {
            id: "text-2".into(),
            bounds: Bounds::new(0.3, 0.3, 5.0, 3.0),
        },
        Command::MoveElement {
            id: "group-1".into(),
            dx_mm: 0.1,
            dy_mm: 0.2,
        },
        Command::SetSizing {
            id: "text-2".into(),
            sizing: Sizing {
                width: SizeRule {
                    mode: SizeMode::Fill,
                    min_mm: Some(2.0),
                    max_mm: None,
                },
                ..Sizing::hug()
            },
        },
        Command::UpdateElement {
            id: "group-1".into(),
            properties: props(json!({"layout": {"gap_mm": 2.0, "padding": {"left_mm": 1.0}}})),
        },
        Command::UpdateElement {
            id: "group-1".into(),
            properties: props(json!({"layout": null, "stroke_mm": 0.2})),
        },
        Command::ReorderElement {
            id: "text-3".into(),
            position: ZPosition::Back,
        },
        Command::MoveToParent {
            id: "text-1".into(),
            parent: Some("group-1".into()),
            index: Some(0),
            bounds: None,
        },
        Command::MoveToParent {
            id: "text-2".into(),
            parent: None,
            index: None,
            bounds: None,
        },
        Command::GroupElements {
            ids: vec!["text-1".into(), "qr-1".into()],
            id: None,
            name: Some("Pair".into()),
            layout: None,
        },
        Command::GroupElements {
            ids: vec!["text-3".into(), "text-2".into()],
            id: Some("inner".into()),
            name: None,
            layout: Some(AutoLayout::default()),
        },
        Command::Ungroup {
            id: "group-1".into(),
        },
        Command::AutoLayout {
            ids: vec!["text-2".into(), "text-3".into()],
        },
        Command::ConvertToTape {
            tape: TapeSpec::laminated(24.0, Color::White, Color::Black),
        },
    ]
}

#[test]
fn tree_commands_invert_exactly() {
    let mut ops = std::collections::BTreeSet::new();
    for cmd in tree_commands() {
        check_inverts(&grouped(), &cmd);
        ops.insert(cmd.op_name());
    }
    for op in [
        "insert_element",
        "set_sizing",
        "move_to_parent",
        "group_elements",
        "ungroup",
        "auto_layout",
    ] {
        assert!(ops.contains(op), "{op} covered");
    }
    let after = check_inverts(
        &user_case(),
        &Command::AutoLayout {
            ids: vec!["text-3".into(), "text-1".into(), "text-2".into()],
        },
    );
    assert_eq!(after.elements.len(), 1);
}

#[test]
fn add_and_insert_into_group() {
    let mut t = grouped();
    Command::AddElement {
        kind: ElementKind::Frame(FrameProps::default()),
        bounds: Bounds::new(1.0, 1.0, 2.0, 2.0),
        name: None,
        id: None,
        index: None,
        parent: Some("group-1".into()),
    }
    .apply(&mut t)
    .unwrap();
    let g = t.element("group-1").unwrap();
    assert_eq!(g.children[2].id, "frame-1");
    assert_eq!(t.parent_of("frame-1").unwrap().unwrap().id, "group-1");
    assert_eq!(
        t.location("frame-1").unwrap(),
        Location {
            parent: Some("group-1".into()),
            index: 2
        }
    );

    // The inverse of removing a subtree inserts it whole.
    let inverse = Command::RemoveElement {
        id: "group-1".into(),
    }
    .apply(&mut t)
    .unwrap();
    let Command::InsertElement {
        parent: None,
        index: Some(3),
        element,
    } = &inverse
    else {
        panic!("expected insert_element, got {inverse:?}");
    };
    assert_eq!(element.children.len(), 3);
    assert!(t.element("text-2").is_none());
}

#[test]
fn duplicate_gives_descendants_fresh_ids() {
    let mut t = grouped();
    Command::DuplicateElement {
        id: "group-1".into(),
        new_id: None,
        dx_mm: 1.0,
        dy_mm: 0.0,
    }
    .apply(&mut t)
    .unwrap();
    let copy = &t.elements[4];
    assert_eq!(copy.id, "frame-1");
    let ids: Vec<&str> = copy.children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["text-4", "text-5"]);
    // Children keep their relative bounds; only the copy's origin moves.
    assert_eq!(copy.children[0].bounds, Bounds::new(0.2, 0.1, 8.0, 4.0));
    assert_eq!(copy.bounds.x, 21.1);

    // A given id names the copy; descendants still get generated ids.
    Command::DuplicateElement {
        id: "group-1".into(),
        new_id: Some("text-7".into()),
        dx_mm: 0.0,
        dy_mm: 0.0,
    }
    .apply(&mut t)
    .unwrap();
    let ids: Vec<&str> = t.elements[4]
        .children
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(ids, ["text-8", "text-9"]);
}

#[test]
fn move_to_parent_keeps_position_and_refuses_cycles() {
    let mut t = grouped();
    let before = t.absolute_bounds("text-1").unwrap();
    Command::MoveToParent {
        id: "text-1".into(),
        parent: Some("group-1".into()),
        index: None,
        bounds: None,
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t.parent_of("text-1").unwrap().unwrap().id, "group-1");
    let after = t.absolute_bounds("text-1").unwrap();
    assert!((after.x - before.x).abs() < 1e-9 && (after.y - before.y).abs() < 1e-9);
    assert_eq!(t.element_index("text-1").unwrap(), 2);

    // Within the same parent, the index counts after the element left, and
    // the stored bounds stay exactly.
    let bounds = t.element("text-2").unwrap().bounds;
    Command::MoveToParent {
        id: "text-2".into(),
        parent: Some("group-1".into()),
        index: Some(2),
        bounds: None,
    }
    .apply(&mut t)
    .unwrap();
    let ids: Vec<&str> = t
        .element("group-1")
        .unwrap()
        .children
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(ids, ["text-3", "text-1", "text-2"]);
    assert_eq!(t.element("text-2").unwrap().bounds, bounds);

    let mut nested = t.clone();
    Command::GroupElements {
        ids: vec!["text-1".into()],
        id: Some("inner".into()),
        name: None,
        layout: None,
    }
    .apply(&mut nested)
    .unwrap();
    let err = Command::MoveToParent {
        id: "group-1".into(),
        parent: Some("inner".into()),
        index: None,
        bounds: None,
    }
    .apply(&mut nested.clone())
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Cannot move `group-1` into itself or descendant `inner`"
    );
    let err = Command::MoveToParent {
        id: "text-3".into(),
        parent: Some("qr-1".into()),
        index: None,
        bounds: None,
    }
    .apply(&mut t)
    .unwrap_err();
    assert_eq!(err.to_string(), "[model error]: Expected frame, got `qr-1`");
}

#[test]
fn group_and_ungroup() {
    let mut t = sample();
    // rect-1 (index 0) and text-1 (index 2): the frame lands where text-1
    // was, above qr-1.
    Command::GroupElements {
        ids: vec!["text-1".into(), "rect-1".into()],
        id: None,
        name: Some("Box".into()),
        layout: None,
    }
    .apply(&mut t)
    .unwrap();
    let ids: Vec<&str> = t.elements.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["qr-1", "frame-1"]);
    let g = &t.elements[1];
    assert_eq!(g.name.as_deref(), Some("Box"));
    // The wrapping frame draws nothing of its own.
    assert_eq!(g.kind, ElementKind::Frame(FrameProps::default()));
    assert_eq!(g.bounds, Bounds::new(0.0, 0.0, 50.0, 9.8));
    let ids: Vec<&str> = g.children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["rect-1", "text-1"]);
    assert_eq!(
        g.children[1].bounds,
        sample().element("text-1").unwrap().bounds
    );

    Command::Ungroup {
        id: "frame-1".into(),
    }
    .apply(&mut t)
    .unwrap();
    let ids: Vec<&str> = t.elements.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["qr-1", "rect-1", "text-1"]);

    // Ungroup re-bases the children to the parent.
    let mut t = grouped();
    Command::Ungroup {
        id: "group-1".into(),
    }
    .apply(&mut t)
    .unwrap();
    assert!((t.element("text-3").unwrap().bounds.x - 30.4).abs() < 1e-9);
}

#[test]
fn tree_errors_leave_template_unchanged() {
    let original = grouped();
    let rotated = Bounds {
        rotation: Rotation::R90,
        ..Bounds::new(0.0, 0.0, 5.0, 5.0)
    };
    let cases: Vec<(Command, &str)> = vec![
        (
            Command::GroupElements {
                ids: vec!["text-1".into(), "text-2".into()],
                id: None,
                name: None,
                layout: None,
            },
            "[model error]: Expected sibling elements for group",
        ),
        (
            Command::GroupElements {
                ids: vec![],
                id: None,
                name: None,
                layout: None,
            },
            "[model error]: Missing element ids, expected at least one",
        ),
        (
            Command::Ungroup { id: "qr-1".into() },
            "[model error]: Expected frame, got `qr-1`",
        ),
        (
            Command::SetBounds {
                id: "group-1".into(),
                bounds: rotated,
            },
            "[model error]: Invalid rotation of frame `group-1`, expected r0",
        ),
        (
            Command::ReplaceElementKind {
                id: "group-1".into(),
                kind: ElementKind::Text(TextProps::default()),
            },
            "[model error]: Cannot change kind of frame `group-1` with children: ungroup first",
        ),
        (
            Command::UpdateElement {
                id: "group-1".into(),
                properties: props(json!({"type": "text"})),
            },
            "[model error]: Cannot change kind of frame `group-1` with children: ungroup first",
        ),
        (
            Command::AddElement {
                kind: ElementKind::Frame(FrameProps::default()),
                bounds: rotated,
                name: None,
                id: None,
                index: None,
                parent: None,
            },
            "[model error]: Invalid rotation of frame `frame-1`, expected r0",
        ),
        (
            Command::AddElement {
                kind: ElementKind::Frame(FrameProps::default()),
                bounds: Bounds::new(0.0, 0.0, 1.0, 1.0),
                name: None,
                id: None,
                index: None,
                parent: Some("text-1".into()),
            },
            "[model error]: Expected frame, got `text-1`",
        ),
        (
            Command::InsertElement {
                parent: None,
                index: None,
                element: group(
                    "group-5",
                    Bounds::new(0.0, 0.0, 1.0, 1.0),
                    None,
                    vec![text("text-3", "", Bounds::new(0.0, 0.0, 1.0, 1.0), None)],
                ),
            },
            "[model error]: Duplicate element id `text-3`",
        ),
        (
            Command::InsertElement {
                parent: None,
                index: None,
                element: {
                    let mut r = Element::new(
                        "line-5",
                        Bounds::new(0.0, 0.0, 1.0, 1.0),
                        ElementKind::Line(LineProps::default()),
                    );
                    r.children
                        .push(text("text-5", "", Bounds::new(0.0, 0.0, 1.0, 1.0), None));
                    r
                },
            },
            "[model error]: Invalid children of `line-5`, expected frame",
        ),
        (
            Command::AutoLayout {
                ids: vec!["rect-1".into(), "text-1".into()],
            },
            "[model error]: Cannot infer layout of `rect-1` and `text-1`: overlapping in one row",
        ),
        (
            Command::ReorderElement {
                id: "text-2".into(),
                position: ZPosition::Index(2),
            },
            "[model error]: Invalid index 2, expected at most 1",
        ),
    ];
    for (cmd, message) in cases {
        let mut t = original.clone();
        let err = cmd.apply(&mut t).unwrap_err();
        assert_eq!(err.to_string(), message, "{}", cmd.op_name());
        assert_eq!(t, original, "{}", cmd.op_name());
    }
}

/// The user's case: "room" on line 1, "rack" and "shelf" side by side on
/// line 2.
#[test]
fn auto_layout_infers_stack_of_rows() {
    let mut t = user_case();
    let before: Vec<(String, Bounds)> = t
        .walk()
        .map(|n| (n.element.id.clone(), n.absolute))
        .collect();
    Command::AutoLayout {
        ids: vec!["text-3".into(), "text-2".into(), "text-1".into()],
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t.elements.len(), 1);
    let stack = &t.elements[0];
    assert_eq!(stack.id, "frame-1");
    assert_eq!(stack.name.as_deref(), Some("Stack"));
    assert_eq!(stack.bounds, Bounds::new(2.0, 0.5, 20.0, 9.0));
    assert_eq!(stack.sizing, Sizing::hug());
    assert_eq!(
        stack.auto_layout().unwrap(),
        &AutoLayout {
            direction: LayoutDirection::Vertical,
            gap_mm: 1.0,
            justify: Justify::Start,
            align: CrossAlign::Start,
            ..AutoLayout::default()
        }
    );
    assert_eq!(stack.children[0].id, "text-1");
    assert_eq!(stack.children[0].bounds, Bounds::new(0.0, 0.0, 20.0, 4.0));
    assert_eq!(stack.children[0].sizing, Sizing::hug());

    let row = &stack.children[1];
    assert_eq!(row.id, "frame-2");
    assert_eq!(row.name.as_deref(), Some("Row"));
    assert_eq!(row.sizing, Sizing::hug());
    let layout = row.auto_layout().unwrap();
    assert_eq!(layout.direction, LayoutDirection::Horizontal);
    assert_eq!(layout.align, CrossAlign::Baseline);
    assert_eq!(layout.justify, Justify::Start);
    assert!((layout.gap_mm - 2.3).abs() < 1e-12);
    let ids: Vec<&str> = row.children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["text-2", "text-3"]);

    // Every element keeps its position on the label.
    for (id, bounds) in before {
        let now = t.absolute_bounds(&id).unwrap();
        assert!(
            (now.x - bounds.x).abs() < 1e-9 && (now.y - bounds.y).abs() < 1e-9,
            "{id}: {now:?} vs {bounds:?}"
        );
    }
}

#[test]
fn auto_layout_of_one_row_and_one_element() {
    // One line: just the row; mixed kinds align centre.
    let mut t = sample();
    Command::AutoLayout {
        ids: vec!["qr-1".into(), "text-1".into()],
    }
    .apply(&mut t)
    .unwrap();
    let row = t.element("frame-1").unwrap();
    assert_eq!(row.name.as_deref(), Some("Row"));
    assert_eq!(row.auto_layout().unwrap().align, CrossAlign::Center);
    assert_eq!(row.auto_layout().unwrap().gap_mm, 1.5);
    // Fit-frame text cannot hug and keeps fixed sizing.
    assert!(t.element("text-1").unwrap().sizing.is_fixed());
    assert_eq!(t.elements.len(), 2);

    // A single element needs no frame: nothing changes.
    let mut t = sample();
    let inverse = Command::AutoLayout {
        ids: vec!["qr-1".into()],
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t, sample());
    assert_eq!(inverse, Command::Batch { commands: vec![] });
}

#[test]
fn update_element_patches_nested_layout() {
    let mut t = grouped();
    let id = "group-1".to_owned();
    let mut update = |v: Value| {
        Command::UpdateElement {
            id: id.clone(),
            properties: props(v),
        }
        .apply(&mut t)
        .unwrap();
        t.element(&id).unwrap().auto_layout().cloned()
    };
    let l = update(json!({"layout": {"gap_mm": 2.0, "direction": "vertical"}})).unwrap();
    assert_eq!((l.gap_mm, l.direction), (2.0, LayoutDirection::Vertical));
    let l = update(json!({"layout": {"padding": {"top_mm": 1.0}, "align": "baseline"}})).unwrap();
    assert_eq!(
        (l.gap_mm, l.padding.top_mm, l.align),
        (2.0, 1.0, CrossAlign::Baseline)
    );
    assert!(update(json!({"layout": null})).is_none());
    let l = update(json!({"layout": {}})).unwrap();
    assert_eq!(l, AutoLayout::default());
}

#[test]
fn walk_and_helpers() {
    let t = grouped();
    let nodes: Vec<(&str, usize, Option<&str>)> = t
        .walk()
        .map(|n| (n.element.id.as_str(), n.depth, n.parent))
        .collect();
    assert_eq!(
        nodes,
        [
            ("rect-1", 0, None),
            ("qr-1", 0, None),
            ("text-1", 0, None),
            ("group-1", 0, None),
            ("text-2", 1, Some("group-1")),
            ("text-3", 1, Some("group-1")),
        ]
    );
    let abs = t.absolute_bounds("text-3").unwrap();
    assert!((abs.x - 30.4).abs() < 1e-9 && (abs.y - 0.8).abs() < 1e-9);
    assert_eq!(t.origin(None).unwrap(), (0.0, 0.0));
    assert_eq!(t.origin(Some("group-1")).unwrap(), (20.1, 0.7));
    assert!(t.parent_of("text-1").unwrap().is_none());
    assert!(t.parent_of("nope").is_err());
    assert_eq!(t.element_index("text-3").unwrap(), 1);
    assert_eq!(t.siblings(Some("group-1")).unwrap().len(), 2);
    assert!(t.siblings(Some("qr-1")).is_err());
    assert_eq!(
        t.next_element_id(&ElementKind::Text(TextProps::default())),
        "text-4"
    );
    // Children lie inside their group; the extent counts top-level bounds.
    assert_eq!(t.content_extent_mm(), 50.0);

    let mut t = t;
    t.element_mut("text-3").unwrap().name = Some("B".into());
    assert_eq!(t.element("text-3").unwrap().name.as_deref(), Some("B"));
    let mut roots = vec![group(
        "x",
        Bounds::new(0.0, 0.0, 1.0, 1.0),
        None,
        vec![text("y", "", Bounds::new(0.0, 0.0, 1.0, 1.0), None)],
    )];
    t.assign_fresh_ids(&mut roots);
    assert_eq!(roots[0].id, "frame-1");
    assert_eq!(roots[0].children[0].id, "text-4");
}

#[test]
fn convert_scales_nested_bounds_and_layout() {
    let mut t = grouped();
    if let ElementKind::Frame(g) = &mut t.elements[3].kind {
        g.stroke_mm = 0.2;
        g.layout = Some(AutoLayout {
            gap_mm: 1.0,
            padding: Padding {
                left_mm: 1.0,
                ..Padding::default()
            },
            ..AutoLayout::default()
        });
    }
    t.elements[3].children[0].sizing.width = SizeRule {
        mode: SizeMode::Hug,
        min_mm: Some(2.0),
        max_mm: None,
    };
    let s = 18.0 / 9.88;
    let out = convert_to_tape(&t, &TapeSpec::laminated(24.0, Color::White, Color::Black)).unwrap();
    let ratio = out.absolute_bounds("text-3").unwrap().x / t.absolute_bounds("text-3").unwrap().x;
    assert!((ratio - s).abs() < 0.01, "{ratio}");
    let ElementKind::Frame(g) = &out.elements[3].kind else {
        panic!("expected frame");
    };
    let l = g.layout.as_ref().unwrap();
    assert!((l.gap_mm / 1.0 - ratio).abs() < 1e-9);
    assert!((l.padding.left_mm - ratio).abs() < 1e-9);
    assert!((g.stroke_mm / 0.2 - ratio).abs() < 1e-9);
    let min = out.elements[3].children[0].sizing.width.min_mm.unwrap();
    assert!((min / 2.0 - ratio).abs() < 1e-9);
}

#[test]
fn serde_shapes() {
    let mut g = group(
        "group-1",
        Bounds::new(1.0, 1.0, 20.0, 6.0),
        Some(AutoLayout {
            gap_mm: 1.0,
            align: CrossAlign::Baseline,
            ..AutoLayout::default()
        }),
        vec![text(
            "text-1",
            "a",
            Bounds::new(0.0, 0.0, 5.0, 4.0),
            Some(8.0),
        )],
    );
    g.sizing.width.mode = SizeMode::Hug;
    g.children[0].sizing = Sizing::hug();
    let v = serde_json::to_value(&g).unwrap();
    assert_eq!(v["sizing"], json!({"width": {"mode": "hug"}}));
    assert_eq!(
        v["kind"],
        json!({
            "type": "frame",
            "layout": {
                "direction": "horizontal",
                "gap_mm": 1.0,
                "padding": {"left_mm": 0.0, "right_mm": 0.0, "top_mm": 0.0, "bottom_mm": 0.0},
                "justify": "start",
                "align": "baseline"
            },
            "stroke_mm": 0.0,
            "fill": false,
            "corner_radius_mm": 0.0
        })
    );
    assert_eq!(
        v["children"][0]["sizing"],
        json!({"width": {"mode": "hug"}, "height": {"mode": "hug"}})
    );
    assert!(v["children"][0].get("children").is_none());
    let back: Element = serde_json::from_value(v).unwrap();
    assert_eq!(back, g);

    // Defaults: `{}` layout, bare frame, sizing with limits.
    let e: Element = serde_json::from_value(json!({
        "id": "frame-2",
        "bounds": {"x": 0, "y": 0, "w": 1, "h": 1},
        "sizing": {"height": {"mode": "fill", "max_mm": 5}},
        "kind": {"type": "frame", "layout": {}}
    }))
    .unwrap();
    assert_eq!(e.auto_layout(), Some(&AutoLayout::default()));
    assert_eq!(e.sizing.width, SizeRule::default());
    assert_eq!(e.sizing.height.max_mm, Some(5.0));
    assert!(e.children.is_empty());
    assert!(
        serde_json::from_value::<Element>(json!({
            "id": "g", "bounds": {"x": 0, "y": 0, "w": 1, "h": 1},
            "kind": {"type": "frame", "layout": {"gapmm": 1}}
        }))
        .is_err()
    );

    // A bare frame is an invisible container: no outline, no fill.
    let bare: ElementKind = serde_json::from_value(json!({"type": "frame"})).unwrap();
    assert_eq!(bare, ElementKind::Frame(FrameProps::default()));
    let ElementKind::Frame(f) = &bare else {
        panic!("expected frame");
    };
    assert_eq!((f.stroke_mm, f.fill, &f.layout), (0.0, false, &None));

    let mut t = grouped();
    t.elements[3].sizing = Sizing::hug();
    let text = serde_json::to_string(&t).unwrap();
    assert_eq!(serde_json::from_str::<Template>(&text).unwrap(), t);
}

#[test]
fn binding_reaches_nested_elements() {
    let t = grouped();
    let bound = bind(&t, &Map::new()).unwrap();
    let ElementKind::Text(text) = &bound.template.element("text-2").unwrap().kind else {
        panic!("expected text");
    };
    assert_eq!(text.content, "Ada Lovelace");
    let names = template_placeholders(&t).unwrap();
    assert!(names.contains_key("text-2"));
}

fn outside_area(t: &Template) -> Vec<String> {
    let p = pt_p750w();
    validate(t, &p, Some(&t.tape))
        .into_iter()
        .filter(|i| i.code == IssueCode::OutsidePrintableArea)
        .filter_map(|i| i.element_id)
        .collect()
}

#[test]
fn layout_placed_elements_skip_stored_position_checks() {
    let mut t = grouped();
    // Stored bottom edge 0.7 + 12.0 + 4.0 lies far beyond the printable height.
    t.elements[3].children[0].bounds.y = 12.0;
    assert_eq!(outside_area(&t), Vec::<String>::new());

    // Nested below a plain frame, the position still follows the layout.
    let inner = group(
        "inner",
        Bounds::new(0.0, 0.0, 5.0, 4.0),
        None,
        vec![text("deep", "x", Bounds::new(0.0, 15.0, 2.0, 2.0), None)],
    );
    t.elements[3].children.push(inner);
    assert_eq!(outside_area(&t), Vec::<String>::new());

    // The layout frame itself is placed by its stored bounds.
    t.elements[3].bounds.y = 12.0;
    assert_eq!(outside_area(&t), ["group-1"]);

    // A fixed top-level element beyond the height is still reported.
    let mut t = grouped();
    t.elements[2].bounds.y = 12.0;
    assert_eq!(outside_area(&t), ["text-1"]);
}

#[test]
fn hug_axes_skip_stored_size_checks() {
    let mut t = grouped();
    t.elements[3].bounds.h = 50.0;
    assert_eq!(outside_area(&t), ["group-1"]);
    t.elements[3].sizing.height.mode = SizeMode::Hug;
    assert_eq!(outside_area(&t), Vec::<String>::new());

    // The stored width of a hugging top-level frame is stale as well, and a
    // zero size on a hug axis is no invalid size.
    t.elements[3].bounds.w = 0.0;
    t.elements[3].sizing.width.mode = SizeMode::Hug;
    let issues = validate(&t, &pt_p750w(), Some(&t.tape));
    assert!(issues.iter().all(|i| i.code != IssueCode::InvalidSize));

    // Hug on an element without natural size acts as fixed.
    t.elements[0].bounds.h = 50.0;
    t.elements[0].sizing.height.mode = SizeMode::Hug;
    assert_eq!(outside_area(&t), ["rect-1"]);
}

#[test]
fn validation_of_the_tree() {
    let p = pt_p750w();
    let t = grouped();
    let issues = validate(&t, &p, Some(&t.tape));
    assert!(issues.is_empty(), "{issues:#?}");

    let mut t = grouped();
    // The group has an auto layout, so the stale stored y of its child is a
    // hint and raises no outside-area error.
    t.elements[3].children[0].bounds.y = 6.0;
    t.elements[3].children[1].id = "text-1".into();
    t.elements[3].bounds.rotation = Rotation::R90;
    t.elements[1]
        .children
        .push(text("text-8", "", Bounds::new(0.0, 0.0, 1.0, 1.0), None));
    t.elements[1].sizing.width.mode = SizeMode::Hug;
    // An empty frame has no content size to hug.
    t.elements[0].sizing.height.mode = SizeMode::Hug;
    t.elements[2].sizing.height.mode = SizeMode::Fill;
    t.elements[3].children[0].sizing.width = SizeRule {
        mode: SizeMode::Fill,
        min_mm: Some(3.0),
        max_mm: Some(2.0),
    };
    let issues = validate(&t, &p, Some(&t.tape));
    let mut found: Vec<(IssueCode, Severity, Option<&str>, &str)> = issues
        .iter()
        .map(|i| {
            (
                i.code,
                i.severity,
                i.element_id.as_deref(),
                i.message.as_str(),
            )
        })
        .collect();
    found.sort();
    let mut expected = vec![
        (
            IssueCode::InvalidNesting,
            Severity::Error,
            Some("qr-1"),
            "Invalid children of qr `qr-1`, expected frame",
        ),
        (
            IssueCode::IneffectiveSizing,
            Severity::Warning,
            Some("rect-1"),
            "Ineffective height hug in `rect-1`: empty frame without content size, acts as fixed",
        ),
        (
            IssueCode::IneffectiveSizing,
            Severity::Warning,
            Some("qr-1"),
            "Ineffective width hug in `qr-1`: qr without natural size, acts as fixed",
        ),
        (
            IssueCode::IneffectiveSizing,
            Severity::Warning,
            Some("text-1"),
            "Ineffective height fill in `text-1`: parent without auto layout, acts as fixed",
        ),
        (
            IssueCode::DuplicateElementId,
            Severity::Error,
            Some("text-1"),
            "Duplicate element id `text-1`",
        ),
        (
            IssueCode::InvalidProperty,
            Severity::Error,
            Some("group-1"),
            "Invalid rotation of frame `group-1`, expected r0",
        ),
        (
            IssueCode::InvalidProperty,
            Severity::Error,
            Some("text-2"),
            "Invalid minimum width 3 in `text-2`, expected at most maximum 2",
        ),
    ];
    expected.sort();
    assert_eq!(found, expected);

    // The schemas carry the new types.
    let schema = serde_json::to_string(&template_schema()).unwrap();
    for name in [
        "children",
        "sizing",
        "space_between",
        "baseline",
        "top_mm",
        "fill",
    ] {
        assert!(schema.contains(name), "{name}");
    }
    let schema = serde_json::to_string(&command_schema()).unwrap();
    for op in [
        "insert_element",
        "group_elements",
        "ungroup",
        "auto_layout",
        "move_to_parent",
        "set_sizing",
    ] {
        assert!(schema.contains(op), "{op}");
    }
}
