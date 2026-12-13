//! Element tree: frames, placements, tree commands with their inverses,
//! layout inference, tree helpers and validation of nested elements.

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

/// Returns a text node; `pt` gives it a fixed font size.
fn text(id: &str, content: &str, pt: Option<f64>) -> Node {
    let mut props = TextProps {
        content: content.to_owned(),
        ..TextProps::default()
    };
    if let Some(pt) = pt {
        props.size = FontSize::Fixed(pt);
    }
    Node::new(id, ElementKind::Text(props))
}

fn free(node: Node, x: f64, y: f64, w: f64, h: f64) -> FreeChild {
    FreeChild {
        position: Point::new(x, y),
        size: Size::<FreeRule>::fixed(w, h),
        node,
    }
}

fn auto(node: Node, size: Size<SizeRule>) -> AutoChild {
    AutoChild { size, node }
}

fn frame(id: &str, arrangement: Arrangement) -> Node {
    Node::new(id, ElementKind::Frame(FrameProps::container(arrangement)))
}

fn hug() -> Size<SizeRule> {
    Size::both(SizeRule::hug())
}

/// Sample plus `group-1`, a row at a float-unfriendly position holding
/// `text-2` (fixed font size, hugging) and `text-3` (fit box, fixed size).
fn grouped() -> Template {
    let mut t = sample();
    t.elements.push(free(
        frame(
            "group-1",
            Arrangement::Auto {
                layout: AutoLayout::default(),
                children: vec![
                    auto(text("text-2", "{{ name }}", Some(8.0)), hug()),
                    auto(text("text-3", "b", None), Size::<SizeRule>::fixed(8.0, 4.0)),
                ],
            },
        ),
        20.1,
        0.7,
        20.0,
        6.0,
    ));
    t
}

/// Like [`grouped`], with `group-1` free: its children at stored positions.
fn free_grouped() -> Template {
    let mut t = sample();
    t.elements.push(free(
        frame(
            "group-1",
            Arrangement::Free {
                children: vec![
                    free(text("text-2", "{{ name }}", Some(8.0)), 0.2, 0.1, 8.0, 4.0),
                    free(text("text-3", "b", None), 10.3, 0.1, 8.0, 4.0),
                ],
            },
        ),
        20.1,
        0.7,
        20.0,
        6.0,
    ));
    t
}

fn group_1(t: &Template) -> Elements<'_> {
    t.children(Some("group-1")).unwrap()
}

fn ids(list: Elements<'_>) -> Vec<&str> {
    list.iter().map(|e| e.id()).collect()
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
        free(text("text-1", "room", Some(10.0)), 2.0, 0.5, 20.0, 4.0),
        free(text("text-2", "rack", Some(8.0)), 2.0, 5.5, 8.0, 4.0),
        free(text("text-3", "shelf", Some(8.0)), 12.3, 5.5, 9.0, 4.0),
    ];
    t
}

fn placement(id: &str, x: f64, y: f64, size: Option<Size<FreeRule>>) -> Placement {
    Placement {
        id: id.into(),
        position: Point::new(x, y),
        size,
    }
}

fn tree_commands() -> Vec<Command> {
    vec![
        Command::AddElement {
            kind: ElementKind::Frame(FrameProps::default()),
            size: Size::<SizeRule>::fixed(3.0, 3.0),
            position: None,
            name: None,
            id: None,
            index: Some(1),
            parent: Some("group-1".into()),
        },
        Command::InsertElement {
            parent: None,
            index: Some(0),
            element: Element::Free(free(
                frame(
                    "group-9",
                    Arrangement::Free {
                        children: vec![free(text("text-9", "x", None), 0.0, 0.0, 2.0, 2.0)],
                    },
                ),
                1.0,
                1.0,
                5.0,
                5.0,
            )),
        },
        Command::InsertElement {
            parent: Some("group-1".into()),
            index: None,
            element: Element::Auto(auto(text("text-9", "x", Some(6.0)), hug())),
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
            dx: 0.1,
            dy: 0.2,
        },
        Command::DuplicateElement {
            id: "text-2".into(),
            new_id: None,
            dx: 0.0,
            dy: 0.0,
        },
        Command::SetPosition {
            id: "group-1".into(),
            position: Point::new(0.3, 0.3),
        },
        Command::MoveElement {
            id: "group-1".into(),
            dx: 0.1,
            dy: 0.2,
        },
        Command::SetSize {
            id: "text-2".into(),
            size: Size {
                width: SizeRule::Fill(Limits {
                    min: Some(2.0),
                    max: None,
                }),
                height: SizeRule::hug(),
            },
        },
        Command::SetSize {
            id: "group-1".into(),
            size: Size {
                width: SizeRule::hug(),
                height: SizeRule::Fixed(6.0),
            },
        },
        Command::UpdateElement {
            id: "group-1".into(),
            properties: props(json!({"layout": {"gap": 2.0, "padding": {"left": 1.0}}})),
        },
        Command::UpdateElement {
            id: "group-1".into(),
            properties: props(json!({"stroke": {"width": 0.2}, "fill": true})),
        },
        Command::ReorderElement {
            id: "text-3".into(),
            position: ZPosition::Back,
        },
        Command::MoveToParent {
            id: "text-1".into(),
            parent: Some("group-1".into()),
            index: Some(0),
            position: None,
            size: None,
        },
        Command::MoveToParent {
            id: "text-2".into(),
            parent: None,
            index: None,
            position: Some(Point::new(1.0, 2.0)),
            size: None,
        },
        Command::SetLayout {
            id: "group-1".into(),
            layout: None,
            placements: vec![
                placement("text-2", 0.0, 0.3, None),
                placement("text-3", 9.1, 0.0, None),
            ],
        },
        Command::SetLayout {
            id: "group-1".into(),
            layout: Some(AutoLayout::column(1.0, Justify::Center, ColumnAlign::End)),
            placements: Vec::new(),
        },
        Command::GroupElements {
            ids: vec!["text-1".into(), "qr-1".into()],
            id: None,
            name: Some("Pair".into()),
            layout: None,
            placements: Vec::new(),
        },
        Command::GroupElements {
            ids: vec!["text-3".into(), "text-2".into()],
            id: Some("inner".into()),
            name: None,
            layout: Some(AutoLayout::default()),
            placements: Vec::new(),
        },
        Command::GroupElements {
            ids: vec!["text-3".into(), "text-2".into()],
            id: Some("inner".into()),
            name: None,
            layout: None,
            placements: vec![
                placement("text-2", 0.0, 0.3, None),
                placement("text-3", 9.1, 0.0, None),
            ],
        },
        Command::Ungroup {
            id: "group-1".into(),
            placements: vec![
                placement("text-2", 0.0, 0.3, None),
                placement("text-3", 9.1, 0.0, None),
            ],
        },
        Command::AutoLayout {
            ids: vec!["text-2".into(), "text-3".into()],
            bounds: vec![
                ChildBounds {
                    id: "text-2".into(),
                    bounds: Bounds::new(0.0, 0.3, 9.0, 3.2),
                },
                ChildBounds {
                    id: "text-3".into(),
                    bounds: Bounds::new(9.1, 0.0, 8.0, 4.0),
                },
            ],
        },
        Command::AutoLayout {
            ids: vec!["qr-1".into(), "text-1".into()],
            bounds: Vec::new(),
        },
        Command::ConvertMedia { media: tape24() },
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
        "set_size",
        "move_to_parent",
        "set_layout",
        "group_elements",
        "ungroup",
        "auto_layout",
    ] {
        assert!(ops.contains(op), "{op} covered");
    }
    // In free frames the model knows every position.
    for cmd in [
        Command::SetLayout {
            id: "group-1".into(),
            layout: Some(AutoLayout::default()),
            placements: Vec::new(),
        },
        Command::Ungroup {
            id: "group-1".into(),
            placements: Vec::new(),
        },
        Command::MoveToParent {
            id: "text-1".into(),
            parent: Some("group-1".into()),
            index: None,
            position: None,
            size: None,
        },
        Command::GroupElements {
            ids: vec!["text-3".into(), "text-2".into()],
            id: None,
            name: None,
            layout: None,
            placements: Vec::new(),
        },
        Command::DuplicateElement {
            id: "text-2".into(),
            new_id: None,
            dx: 1.0,
            dy: 0.5,
        },
        Command::SetPosition {
            id: "text-3".into(),
            position: Point::new(1.0, 1.0),
        },
    ] {
        check_inverts(&free_grouped(), &cmd);
    }
    let after = check_inverts(
        &user_case(),
        &Command::AutoLayout {
            ids: vec!["text-3".into(), "text-1".into(), "text-2".into()],
            bounds: Vec::new(),
        },
    );
    assert_eq!(after.elements.len(), 1);
}

#[test]
fn set_layout_off_takes_placements_and_undoes_exactly() {
    let mut original = grouped();
    Command::SetSize {
        id: "text-3".into(),
        size: Size {
            width: SizeRule::Fill(Limits {
                min: Some(2.0),
                max: None,
            }),
            height: SizeRule::Fixed(4.0),
        },
    }
    .apply(&mut original)
    .unwrap();

    // A fill axis has no size in a free frame: the placement must give one.
    let mut t = original.clone();
    let missing_size = Command::SetLayout {
        id: "group-1".into(),
        layout: None,
        placements: vec![
            placement("text-2", 0.0, 0.3, None),
            placement("text-3", 9.1, 0.0, None),
        ],
    };
    assert_eq!(
        missing_size.apply(&mut t).unwrap_err().to_string(),
        "[model error]: Invalid fill size of `text-3`, parent without auto layout"
    );
    let missing_position = Command::SetLayout {
        id: "group-1".into(),
        layout: None,
        placements: vec![placement("text-3", 9.1, 0.0, None)],
    };
    assert_eq!(
        missing_position.apply(&mut t).unwrap_err().to_string(),
        "[model error]: Missing position of `text-2`, expected in free parent"
    );
    assert_eq!(t, original);

    let cmd = Command::SetLayout {
        id: "group-1".into(),
        layout: None,
        placements: vec![
            placement("text-2", 0.0, 0.3, None),
            placement("text-3", 9.1, 0.0, Some(Size::<FreeRule>::fixed(10.9, 4.0))),
        ],
    };
    let after = check_inverts(&original, &cmd);
    let children = group_1(&after);
    assert!(!children.is_auto());
    let text2 = children.get(0).unwrap();
    assert_eq!(text2.position(), Some(Point::new(0.0, 0.3)));
    assert_eq!(text2.size(), hug());
    let text3 = children.get(1).unwrap();
    assert_eq!(text3.position(), Some(Point::new(9.1, 0.0)));
    assert_eq!(text3.size(), Size::<SizeRule>::fixed(10.9, 4.0));
    let abs = after.absolute_position("text-3").unwrap();
    assert!((abs.x - 29.2).abs() < 1e-9 && (abs.y - 0.7).abs() < 1e-9);

    // Turning the layout on again drops the positions and keeps the sizes.
    let mut on = after.clone();
    Command::SetLayout {
        id: "group-1".into(),
        layout: Some(AutoLayout::default()),
        placements: Vec::new(),
    }
    .apply(&mut on)
    .unwrap();
    let children = group_1(&on);
    assert!(children.is_auto());
    assert_eq!(children.get(1).unwrap().position(), None);
    assert_eq!(
        children.get(1).unwrap().size(),
        Size::<SizeRule>::fixed(10.9, 4.0)
    );

    // On a frame with layout, a layout replaces it whole.
    let mut t = grouped();
    let column = AutoLayout::column(2.0, Justify::End, ColumnAlign::Center);
    let inverse = Command::SetLayout {
        id: "group-1".into(),
        layout: Some(column.clone()),
        placements: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t.node("group-1").unwrap().auto_layout(), Some(&column));
    assert_eq!(
        inverse,
        Command::SetLayout {
            id: "group-1".into(),
            layout: Some(AutoLayout::default()),
            placements: Vec::new(),
        }
    );
}

#[test]
fn move_to_parent_from_auto_to_free_and_undo() {
    let mut original = grouped();
    Command::SetSize {
        id: "text-2".into(),
        size: Size {
            width: SizeRule::fill(),
            height: SizeRule::hug(),
        },
    }
    .apply(&mut original)
    .unwrap();

    let mut t = original.clone();
    let cases = [
        (
            Command::MoveToParent {
                id: "text-2".into(),
                parent: None,
                index: None,
                position: None,
                size: None,
            },
            "[model error]: Missing position of `text-2`, expected in free parent",
        ),
        (
            Command::MoveToParent {
                id: "text-2".into(),
                parent: None,
                index: None,
                position: Some(Point::new(1.0, 1.0)),
                size: None,
            },
            "[model error]: Invalid fill size of `text-2`, parent without auto layout",
        ),
        (
            Command::MoveToParent {
                id: "qr-1".into(),
                parent: Some("group-1".into()),
                index: None,
                position: Some(Point::new(1.0, 1.0)),
                size: None,
            },
            "[model error]: Invalid position of `qr-1`, parent has auto layout",
        ),
    ];
    for (cmd, message) in cases {
        assert_eq!(cmd.apply(&mut t).unwrap_err().to_string(), message);
        assert_eq!(t, original);
    }

    let cmd = Command::MoveToParent {
        id: "text-2".into(),
        parent: None,
        index: Some(1),
        position: Some(Point::new(1.5, 2.5)),
        size: Some(Size {
            width: SizeRule::Fixed(12.0),
            height: SizeRule::hug(),
        }),
    };
    let after = check_inverts(&original, &cmd);
    let moved = after.element("text-2").unwrap();
    assert_eq!(after.element_index("text-2").unwrap(), 1);
    assert_eq!(moved.position(), Some(Point::new(1.5, 2.5)));
    assert_eq!(moved.size_rule(Axis::X), SizeRule::Fixed(12.0));
    assert_eq!(ids(group_1(&after)), ["text-3"]);

    // Into an auto-layout frame the position goes; the size stays.
    let into = check_inverts(
        &original,
        &Command::MoveToParent {
            id: "qr-1".into(),
            parent: Some("group-1".into()),
            index: None,
            position: None,
            size: None,
        },
    );
    let qr = into.element("qr-1").unwrap();
    assert_eq!(qr.position(), None);
    assert_eq!(qr.size(), Size::<SizeRule>::fixed(9.0, 9.0));
}

#[test]
fn add_and_insert_into_group() {
    let mut t = grouped();
    Command::AddElement {
        kind: ElementKind::Frame(FrameProps::default()),
        size: Size::<SizeRule>::fixed(2.0, 2.0),
        position: None,
        name: None,
        id: None,
        index: None,
        parent: Some("group-1".into()),
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(group_1(&t).get(2).unwrap().id(), "frame-1");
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
    assert_eq!(element.node().children().len(), 3);
    assert!(t.node("text-2").is_none());
}

#[test]
fn duplicate_gives_descendants_fresh_ids() {
    let mut t = grouped();
    Command::DuplicateElement {
        id: "group-1".into(),
        new_id: None,
        dx: 1.0,
        dy: 0.0,
    }
    .apply(&mut t)
    .unwrap();
    let copy = &t.elements[4];
    assert_eq!(copy.node.id, "frame-1");
    assert_eq!(ids(copy.node.children()), ["text-4", "text-5"]);
    // Children keep their sizes; only the copy's position moves.
    assert_eq!(copy.node.children().get(0).unwrap().size(), hug());
    assert_eq!(copy.position.x, 21.1);

    // A given id names the copy; descendants still get generated ids.
    Command::DuplicateElement {
        id: "group-1".into(),
        new_id: Some("text-7".into()),
        dx: 0.0,
        dy: 0.0,
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(ids(t.elements[4].node.children()), ["text-8", "text-9"]);

    // The layout places a copy in an auto-layout frame: no offset.
    let err = Command::DuplicateElement {
        id: "text-2".into(),
        new_id: None,
        dx: 1.0,
        dy: 0.0,
    }
    .apply(&mut t)
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Invalid position of `text-2`, parent has auto layout"
    );
}

#[test]
fn move_to_parent_keeps_position_and_refuses_cycles() {
    let mut t = free_grouped();
    let before = t.absolute_position("text-1").unwrap();
    Command::MoveToParent {
        id: "text-1".into(),
        parent: Some("group-1".into()),
        index: None,
        position: None,
        size: None,
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t.parent_of("text-1").unwrap().unwrap().id, "group-1");
    let after = t.absolute_position("text-1").unwrap();
    assert!((after.x - before.x).abs() < 1e-9 && (after.y - before.y).abs() < 1e-9);
    assert_eq!(t.element_index("text-1").unwrap(), 2);

    // Within the same parent, the index counts after the element left, and
    // the stored position stays exactly.
    let position = t.element("text-2").unwrap().position();
    Command::MoveToParent {
        id: "text-2".into(),
        parent: Some("group-1".into()),
        index: Some(2),
        position: None,
        size: None,
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(ids(group_1(&t)), ["text-3", "text-1", "text-2"]);
    assert_eq!(t.element("text-2").unwrap().position(), position);

    let mut nested = t.clone();
    Command::GroupElements {
        ids: vec!["text-1".into()],
        id: Some("inner".into()),
        name: None,
        layout: None,
        placements: Vec::new(),
    }
    .apply(&mut nested)
    .unwrap();
    let err = Command::MoveToParent {
        id: "group-1".into(),
        parent: Some("inner".into()),
        index: None,
        position: None,
        size: None,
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
        position: None,
        size: None,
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
        placements: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(ids(t.top_level()), ["qr-1", "frame-1"]);
    let g = &t.elements[1];
    assert_eq!(g.node.name.as_deref(), Some("Box"));
    // The wrapping frame draws nothing of its own and hugs its children.
    let ElementKind::Frame(f) = &g.node.kind else {
        panic!("expected frame");
    };
    assert_eq!((f.stroke, f.fill, f.corner_radius), (None, false, 0.0));
    assert_eq!(g.position, Point::new(0.0, 0.0));
    assert_eq!(g.size, Size::both(FreeRule::hug()));
    assert!(g.node.has_natural_size());
    assert_eq!(ids(g.node.children()), ["rect-1", "text-1"]);
    assert_eq!(g.node.children().get(1), sample().element("text-1"));

    Command::Ungroup {
        id: "frame-1".into(),
        placements: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(ids(t.top_level()), ["qr-1", "rect-1", "text-1"]);

    // Ungroup re-bases the children to the parent.
    let mut t = free_grouped();
    Command::Ungroup {
        id: "group-1".into(),
        placements: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    let p = t.element("text-3").unwrap().position().unwrap();
    assert!((p.x - 30.4).abs() < 1e-9 && (p.y - 0.8).abs() < 1e-9);

    // Children of an auto-layout frame need placements in a free parent;
    // the placement is relative to the frame.
    let mut t = grouped();
    let err = Command::Ungroup {
        id: "group-1".into(),
        placements: Vec::new(),
    }
    .apply(&mut t)
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Missing position of `text-2`, expected in free parent"
    );
    Command::Ungroup {
        id: "group-1".into(),
        placements: vec![
            placement("text-2", 0.0, 1.0, None),
            placement("text-3", 9.0, 1.0, None),
        ],
    }
    .apply(&mut t)
    .unwrap();
    let p = t.element("text-3").unwrap().position().unwrap();
    assert!((p.x - 29.1).abs() < 1e-9 && (p.y - 1.7).abs() < 1e-9);

    // Grouping in an auto-layout parent: the frame is placed by the layout.
    let mut t = grouped();
    Command::GroupElements {
        ids: vec!["text-2".into(), "text-3".into()],
        id: Some("inner".into()),
        name: None,
        layout: None,
        placements: vec![
            placement("text-2", 1.0, 0.5, None),
            placement("text-3", 10.0, 0.0, None),
        ],
    }
    .apply(&mut t)
    .unwrap();
    let inner = t.element("inner").unwrap();
    assert_eq!(inner.position(), None);
    assert_eq!(inner.size(), hug());
    let children = inner.children();
    assert_eq!(
        children.get(0).unwrap().position(),
        Some(Point::new(0.0, 0.5))
    );
    assert_eq!(
        children.get(1).unwrap().position(),
        Some(Point::new(9.0, 0.0))
    );
}

#[test]
fn tree_errors_leave_template_unchanged() {
    let original = grouped();
    let cases: Vec<(Command, &str)> = vec![
        (
            Command::GroupElements {
                ids: vec!["text-1".into(), "text-2".into()],
                id: None,
                name: None,
                layout: None,
                placements: Vec::new(),
            },
            "[model error]: Expected sibling elements for group",
        ),
        (
            Command::GroupElements {
                ids: vec![],
                id: None,
                name: None,
                layout: None,
                placements: Vec::new(),
            },
            "[model error]: Missing element ids, expected at least one",
        ),
        (
            Command::GroupElements {
                ids: vec!["text-2".into(), "text-3".into()],
                id: None,
                name: None,
                layout: None,
                placements: Vec::new(),
            },
            "[model error]: Missing position of `text-2`, expected in free parent",
        ),
        (
            Command::Ungroup {
                id: "qr-1".into(),
                placements: Vec::new(),
            },
            "[model error]: Expected frame, got `qr-1`",
        ),
        (
            Command::SetLayout {
                id: "qr-1".into(),
                layout: None,
                placements: Vec::new(),
            },
            "[model error]: Expected frame, got `qr-1`",
        ),
        (
            Command::SetPosition {
                id: "text-2".into(),
                position: Point::default(),
            },
            "[model error]: Invalid position of `text-2`, parent has auto layout",
        ),
        (
            Command::MoveElement {
                id: "text-3".into(),
                dx: 1.0,
                dy: 0.0,
            },
            "[model error]: Invalid position of `text-3`, parent has auto layout",
        ),
        (
            Command::SetSize {
                id: "group-1".into(),
                size: Size::both(SizeRule::fill()),
            },
            "[model error]: Invalid fill size of `group-1`, parent without auto layout",
        ),
        (
            Command::ReplaceElementKind {
                id: "group-1".into(),
                kind: ElementKind::Text(TextProps::default()),
            },
            "[model error]: Cannot change kind of frame `group-1` with children: ungroup first",
        ),
        (
            Command::ReplaceElementKind {
                id: "group-1".into(),
                kind: ElementKind::Frame(FrameProps::default()),
            },
            "[model error]: Cannot switch layout of `group-1` through its kind: use set_layout",
        ),
        (
            Command::ReplaceElementKind {
                id: "qr-1".into(),
                kind: ElementKind::Frame(FrameProps::container(Arrangement::Free {
                    children: vec![free(text("text-8", "", None), 0.0, 0.0, 1.0, 1.0)],
                })),
            },
            "[model error]: Cannot change children of `qr-1` through its kind",
        ),
        (
            Command::UpdateElement {
                id: "group-1".into(),
                properties: props(json!({"type": "text"})),
            },
            "[model error]: Cannot change kind of frame `group-1` with children: ungroup first",
        ),
        (
            Command::UpdateElement {
                id: "group-1".into(),
                properties: props(json!({"layout": null})),
            },
            "[model error]: Cannot switch layout of `group-1` through its kind: use set_layout",
        ),
        (
            Command::UpdateElement {
                id: "group-1".into(),
                properties: props(json!({"children": []})),
            },
            "[model error]: Cannot change children of `group-1` through its kind",
        ),
        (
            Command::AddElement {
                kind: ElementKind::Frame(FrameProps::default()),
                size: Size::<SizeRule>::fixed(1.0, 1.0),
                position: Some(Point::default()),
                name: None,
                id: None,
                index: None,
                parent: Some("text-1".into()),
            },
            "[model error]: Expected frame, got `text-1`",
        ),
        (
            Command::AddElement {
                kind: ElementKind::Frame(FrameProps::default()),
                size: Size::<SizeRule>::fixed(1.0, 1.0),
                position: Some(Point::default()),
                name: None,
                id: None,
                index: None,
                parent: Some("group-1".into()),
            },
            "[model error]: Invalid position of `frame-1`, parent has auto layout",
        ),
        (
            Command::InsertElement {
                parent: None,
                index: None,
                element: Element::Free(free(
                    frame(
                        "group-5",
                        Arrangement::Free {
                            children: vec![free(text("text-3", "", None), 0.0, 0.0, 1.0, 1.0)],
                        },
                    ),
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                )),
            },
            "[model error]: Duplicate element id `text-3`",
        ),
        (
            Command::InsertElement {
                parent: Some("group-1".into()),
                index: None,
                element: Element::Free(free(text("text-5", "", None), 0.0, 0.0, 1.0, 1.0)),
            },
            "[model error]: Invalid position of `text-5`, parent has auto layout",
        ),
        (
            Command::InsertElement {
                parent: None,
                index: None,
                element: Element::Auto(auto(text("text-5", "", None), hug())),
            },
            "[model error]: Missing position of `text-5`, expected in free parent",
        ),
        (
            Command::AutoLayout {
                ids: vec!["rect-1".into(), "text-1".into()],
                bounds: Vec::new(),
            },
            "[model error]: Cannot infer layout of `rect-1` and `text-1`: overlapping in one row",
        ),
        (
            Command::AutoLayout {
                ids: vec!["text-2".into(), "text-3".into()],
                bounds: Vec::new(),
            },
            "[model error]: Missing bounds of `text-2`, size depends on layout",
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
    Command::AutoLayout {
        ids: vec!["text-3".into(), "text-2".into(), "text-1".into()],
        bounds: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t.elements.len(), 1);
    let stack = &t.elements[0];
    assert_eq!(stack.node.id, "frame-1");
    assert_eq!(stack.node.name.as_deref(), Some("Stack"));
    assert_eq!(stack.position, Point::new(2.0, 0.5));
    assert_eq!(stack.size, Size::both(FreeRule::hug()));
    assert_eq!(
        stack.node.auto_layout().unwrap(),
        &AutoLayout::column(1.0, Justify::Start, ColumnAlign::Start)
    );
    let children = stack.node.children();
    assert_eq!(children.get(0).unwrap().id(), "text-1");
    assert_eq!(children.get(0).unwrap().size(), hug());

    let row = children.get(1).unwrap();
    assert_eq!(row.id(), "frame-2");
    assert_eq!(row.name(), Some("Row"));
    assert_eq!(row.size(), hug());
    let layout = row.node().auto_layout().unwrap();
    assert_eq!(layout.direction(), LayoutDirection::Horizontal);
    assert_eq!(layout.align(), CrossAlign::Baseline);
    assert_eq!(layout.justify(), Justify::Start);
    assert!((layout.gap() - 2.3).abs() < 1e-12);
    assert_eq!(ids(row.children()), ["text-2", "text-3"]);
}

#[test]
fn auto_layout_of_one_row_and_one_element() {
    // One line: just the row; mixed kinds align centre.
    let mut t = sample();
    Command::AutoLayout {
        ids: vec!["qr-1".into(), "text-1".into()],
        bounds: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    let row = t.node("frame-1").unwrap();
    assert_eq!(row.name.as_deref(), Some("Row"));
    assert_eq!(row.auto_layout().unwrap().align(), CrossAlign::Center);
    assert_eq!(row.auto_layout().unwrap().gap(), 1.5);
    // Fit-box text cannot hug and keeps its fixed size.
    assert_eq!(
        t.element("text-1").unwrap().size(),
        Size::<SizeRule>::fixed(37.0, 8.0)
    );
    assert_eq!(t.elements.len(), 2);

    // A single element needs no frame: nothing changes.
    let mut t = sample();
    let inverse = Command::AutoLayout {
        ids: vec!["qr-1".into()],
        bounds: Vec::new(),
    }
    .apply(&mut t)
    .unwrap();
    assert_eq!(t, sample());
    assert_eq!(inverse, Command::Batch { commands: vec![] });

    // A hugging text needs its resolved box.
    let mut t = user_case();
    t.elements[0].size = Size::both(FreeRule::hug());
    let ids = vec!["text-1".to_owned(), "text-2".to_owned()];
    assert_eq!(
        propose_auto_layout(&t, &ids, &[]).unwrap_err().to_string(),
        "[model error]: Missing bounds of `text-1`, size depends on layout"
    );
    let bounds = [ChildBounds {
        id: "text-1".into(),
        bounds: Bounds::new(2.0, 0.5, 15.0, 3.5),
    }];
    let p = propose_auto_layout(&t, &ids, &bounds).unwrap();
    let frame = p.frame.unwrap();
    assert_eq!(frame.as_ref().position(), Some(Point::new(2.0, 0.5)));
    assert_eq!(
        frame.node().auto_layout().unwrap().direction(),
        LayoutDirection::Vertical
    );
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
        .map(|_| t.node(&id).unwrap().auto_layout().cloned().unwrap())
    };
    let l = update(json!({"layout": {"gap": 2.0, "direction": "vertical"}})).unwrap();
    assert_eq!((l.gap(), l.direction()), (2.0, LayoutDirection::Vertical));
    let l = update(json!({"layout": {"padding": {"top": 1.0}, "align": "end"}})).unwrap();
    assert_eq!(
        (l.gap(), l.padding().top, l.align()),
        (2.0, 1.0, CrossAlign::End)
    );
    // Baseline belongs to rows.
    let err = update(json!({"layout": {"align": "baseline"}})).unwrap_err();
    assert!(
        err.to_string().contains("unknown variant `baseline`"),
        "{err}"
    );
    let l = update(json!({"layout": {"direction": "horizontal", "align": "baseline"}})).unwrap();
    assert_eq!(l.align(), CrossAlign::Baseline);

    // An empty frame may switch its layout through its kind.
    let mut t = sample();
    Command::UpdateElement {
        id: "rect-1".into(),
        properties: props(json!({"layout": {"direction": "vertical"}})),
    }
    .apply(&mut t)
    .unwrap();
    assert!(t.node("rect-1").unwrap().auto_layout().is_some());
}

#[test]
fn walk_and_helpers() {
    let t = grouped();
    let nodes: Vec<(&str, usize, Option<&str>, Option<Point>)> = t
        .walk()
        .map(|n| (n.element.id(), n.depth, n.parent, n.absolute))
        .collect();
    assert_eq!(
        nodes,
        [
            ("rect-1", 0, None, Some(Point::new(0.0, 0.0))),
            ("qr-1", 0, None, Some(Point::new(0.5, 0.4))),
            ("text-1", 0, None, Some(Point::new(11.0, 0.9))),
            ("group-1", 0, None, Some(Point::new(20.1, 0.7))),
            ("text-2", 1, Some("group-1"), None),
            ("text-3", 1, Some("group-1"), None),
        ]
    );
    assert_eq!(t.origin(None).unwrap(), Some(Point::default()));
    assert_eq!(
        t.origin(Some("group-1")).unwrap(),
        Some(Point::new(20.1, 0.7))
    );
    assert!(t.parent_of("text-1").unwrap().is_none());
    assert!(t.parent_of("nope").is_err());
    assert_eq!(t.element_index("text-3").unwrap(), 1);
    assert_eq!(group_1(&t).len(), 2);
    assert!(group_1(&t).is_auto());
    assert!(t.children(Some("qr-1")).is_err());
    assert_eq!(
        t.next_element_id(&ElementKind::Text(TextProps::default())),
        "text-4"
    );
    // The extent counts top-level boxes.
    assert_eq!(t.content_extent(), Some(50.0));
    assert_eq!(t.element("text-2").unwrap().known_size(Axis::X), None);
    assert_eq!(t.element("text-3").unwrap().known_size(Axis::X), Some(8.0));

    let ft = free_grouped();
    let abs = ft.absolute_position("text-3").unwrap();
    assert!((abs.x - 30.4).abs() < 1e-9 && (abs.y - 0.8).abs() < 1e-9);

    let mut t = t;
    t.node_mut("text-3").unwrap().name = Some("B".into());
    assert_eq!(t.element("text-3").unwrap().name(), Some("B"));
    let mut roots = vec![frame(
        "x",
        Arrangement::Free {
            children: vec![free(text("y", "", None), 0.0, 0.0, 1.0, 1.0)],
        },
    )];
    t.assign_fresh_ids(&mut roots);
    assert_eq!(roots[0].id, "frame-1");
    assert_eq!(roots[0].children().get(0).unwrap().id(), "text-4");
}

#[test]
fn convert_scales_nested_placements_and_layout() {
    let mut t = free_grouped();
    if let ElementKind::Frame(g) = &mut t.elements[3].node.kind {
        g.stroke = Some(Stroke::new(0.2));
        if let Arrangement::Free { children } = &mut g.arrangement {
            children[0].size.width = FreeRule::Hug(Limits {
                min: Some(2.0),
                max: None,
            });
        }
    }
    let tape = tape24();
    let s = 18.06 / 9.87;
    let out = convert_media(&t, &tape).unwrap();
    let ratio =
        out.absolute_position("text-3").unwrap().x / t.absolute_position("text-3").unwrap().x;
    assert!((ratio - s).abs() < 0.01, "{ratio}");
    let ElementKind::Frame(g) = &out.elements[3].node.kind else {
        panic!("expected frame");
    };
    assert!((g.stroke.unwrap().width / 0.2 - ratio).abs() < 1e-9);
    let SizeRule::Hug(limits) = out.element("text-2").unwrap().size_rule(Axis::X) else {
        panic!("expected hug");
    };
    assert!((limits.min.unwrap() / 2.0 - ratio).abs() < 1e-9);

    let mut t = grouped();
    Command::UpdateElement {
        id: "group-1".into(),
        properties: props(json!({"layout": {"gap": 1.0, "padding": {"left": 1.0}}})),
    }
    .apply(&mut t)
    .unwrap();
    let out = convert_media(&t, &tape).unwrap();
    let l = out.node("group-1").unwrap().auto_layout().unwrap();
    assert!((l.gap() - ratio).abs() < 1e-9);
    assert!((l.padding().left - ratio).abs() < 1e-9);
    let SizeRule::Fixed(w) = out.element("text-3").unwrap().size_rule(Axis::X) else {
        panic!("expected fixed");
    };
    assert!((w / 8.0 - ratio).abs() < 1e-9);
}

#[test]
fn serde_shapes() {
    let g = free(
        frame(
            "group-1",
            Arrangement::Auto {
                layout: AutoLayout::row(1.0, Justify::Start, RowAlign::Baseline),
                children: vec![auto(text("text-1", "a", Some(8.0)), hug())],
            },
        ),
        1.0,
        1.0,
        20.0,
        6.0,
    );
    let v = serde_json::to_value(&g).unwrap();
    assert_eq!(v["position"], json!({"x": 1.0, "y": 1.0}));
    assert_eq!(v["size"], json!({"width": 20.0, "height": 6.0}));
    assert_eq!(
        v["kind"],
        json!({
            "type": "frame",
            "fill": false,
            "corner_radius": 0.0,
            "layout": {
                "direction": "horizontal",
                "gap": 1.0,
                "justify": "start",
                "align": "baseline"
            },
            "children": [{
                "id": "text-1",
                "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                "kind": {
                    "type": "text",
                    "content": "a",
                    "font": {"family": "sans-serif", "weight": 400, "italic": false},
                    "size": 8.0,
                    "align": {"horizontal": "left", "vertical": "center"},
                    "line_spacing": 1.0
                }
            }]
        })
    );
    let back: FreeChild = serde_json::from_value(v).unwrap();
    assert_eq!(back, g);

    // A bare frame is an invisible container: no outline, no fill, no
    // children, which stay out of the file.
    let bare: ElementKind = serde_json::from_value(json!({"type": "frame"})).unwrap();
    assert_eq!(bare, ElementKind::Frame(FrameProps::default()));
    assert!(bare.children().is_empty());
    assert!(
        serde_json::to_value(&bare)
            .unwrap()
            .get("children")
            .is_none()
    );
    let rect = serde_json::to_value(ElementKind::Frame(FrameProps::rectangle())).unwrap();
    assert_eq!(rect["stroke"], json!({"width": 0.3}));
    // A layout needs its direction.
    assert!(serde_json::from_value::<ElementKind>(json!({"type": "frame", "layout": {}})).is_err());

    let text = serde_json::to_string(&grouped()).unwrap();
    assert_eq!(serde_json::from_str::<Template>(&text).unwrap(), grouped());
}

#[test]
fn binding_reaches_nested_elements() {
    let t = grouped();
    let bound = bind(&t, &Map::new()).unwrap();
    let ElementKind::Text(text) = &bound.template.node("text-2").unwrap().kind else {
        panic!("expected text");
    };
    assert_eq!(text.content, "Ada Lovelace");
    let names = template_placeholders(&t).unwrap();
    assert!(names.contains_key("text-2"));
}

/// Returns 24 mm Brother tape at 180 dpi.
fn tape24() -> Media {
    Media::Tape(
        TapeMedia::brother(Cassette::laminated(24.0, Color::White, Color::Black), 180).unwrap(),
    )
}

fn outside_area(t: &Template) -> Vec<String> {
    let p = pt_p750w();
    validate(t, &p, Some(&t.media.as_tape().unwrap().cassette()))
        .into_iter()
        .filter(|i| i.code == IssueCode::OutsidePrintableArea)
        .filter_map(|i| i.element_id)
        .collect()
}

#[test]
fn printable_area_of_free_chains() {
    // Children of a free frame are checked at their label position.
    let mut t = free_grouped();
    assert_eq!(outside_area(&t), Vec::<String>::new());
    if let ElementKind::Frame(f) = &mut t.elements[3].node.kind
        && let Arrangement::Free { children } = &mut f.arrangement
    {
        children[0].position.y = 6.0;
    }
    assert_eq!(outside_area(&t), ["text-2"]);

    // Below an auto-layout frame only the renderer knows positions.
    let mut t = grouped();
    t.elements[3].position.y = 12.0;
    assert_eq!(outside_area(&t), ["group-1"]);

    // Hug axes skip the far edge; hug without natural size acts as fixed.
    let mut t = grouped();
    t.elements[3].size.height = FreeRule::Fixed(50.0);
    assert_eq!(outside_area(&t), ["group-1"]);
    t.elements[3].size.height = FreeRule::hug();
    assert_eq!(outside_area(&t), Vec::<String>::new());
    t.elements[0].size.height = FreeRule::Hug(Limits {
        min: Some(50.0),
        max: None,
    });
    assert_eq!(outside_area(&t), ["rect-1"]);
}

#[test]
fn validation_of_the_tree() {
    let p = pt_p750w();
    let t = grouped();
    let issues = validate(&t, &p, Some(&t.media.as_tape().unwrap().cassette()));
    assert!(issues.is_empty(), "{issues:#?}");

    let mut t = grouped();
    if let ElementKind::Frame(f) = &mut t.elements[3].node.kind
        && let Arrangement::Auto { children, .. } = &mut f.arrangement
    {
        children[1].node.id = "text-1".into();
        children[0].size.width = SizeRule::Fill(Limits {
            min: Some(3.0),
            max: Some(2.0),
        });
    }
    // Neither the QR code in fit box nor an empty frame has a natural size.
    t.elements[1].size.width = FreeRule::hug();
    t.elements[0].size.height = FreeRule::hug();
    t.elements[2].size.width = FreeRule::Fixed(-1.0);
    let issues = validate(&t, &p, Some(&t.media.as_tape().unwrap().cassette()));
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
            IssueCode::DuplicateElementId,
            Severity::Error,
            Some("text-1"),
            "Duplicate element id `text-1`",
        ),
        (
            IssueCode::InvalidSize,
            Severity::Error,
            Some("text-1"),
            "Invalid width of `text-1`: -1.00 mm, expected positive",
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
        "position",
        "space_between",
        "baseline",
        "fill",
        "fit_box",
        "corner_radius",
        "when_missing",
        "enforce",
        "printable",
        "brother_ptouch",
        "orientation",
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
        "set_size",
        "set_position",
        "set_layout",
        "update_media",
        "set_media",
        "convert_media",
    ] {
        assert!(schema.contains(op), "{op}");
    }
}
