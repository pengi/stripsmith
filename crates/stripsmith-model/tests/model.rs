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

fn data(v: Value) -> Map<String, Value> {
    props(v)
}

fn codes(issues: &[Issue]) -> Vec<IssueCode> {
    issues.iter().map(|i| i.code).collect()
}

fn kind<'a>(t: &'a Template, id: &str) -> &'a ElementKind {
    &t.node(id).unwrap().kind
}

fn tape_mut(t: &mut Template) -> &mut TapeMedia {
    t.media.as_tape_mut().unwrap()
}

fn cassette(t: &Template) -> Cassette {
    t.media.as_tape().unwrap().cassette()
}

/// Returns horizontal Brother tape of `size` mm at 180 dpi.
fn brother(size: f64, color: Color) -> Media {
    Media::Tape(TapeMedia::brother(Cassette::laminated(size, color, Color::Black), 180).unwrap())
}

fn update_media(t: &mut Template, v: Value) -> Command {
    Command::UpdateMedia {
        properties: props(v),
    }
    .apply(t)
    .unwrap()
}

#[test]
fn sample_round_trip_is_canonical() {
    let t = sample();
    let fixture: Value = serde_json::from_str(SAMPLE).unwrap();
    assert_eq!(to_json(&t), fixture);
    let text = serde_json::to_string_pretty(&t).unwrap();
    let back: Template = serde_json::from_str(&text).unwrap();
    assert_eq!(back, t);
}

#[test]
fn sample_validates_clean() {
    let t = sample();
    let issues = validate(&t, &pt_p750w(), Some(&cassette(&t)));
    assert!(issues.is_empty(), "{issues:#?}");
}

#[test]
fn unknown_keys_rejected() {
    let bad = SAMPLE.replace(
        "\"error_correction\": \"medium\"",
        "\"error_correction\": \"medium\", \"colour\": 1",
    );
    assert!(serde_json::from_str::<Template>(&bad).is_err());
}

#[test]
fn minimal_element_json_uses_defaults() {
    let cmd: Command = serde_json::from_value(json!({
        "op": "add_element",
        "kind": {"type": "text", "content": "Hi"},
        "position": {"x": 0, "y": 0},
        "size": {"width": 10, "height": 5}
    }))
    .unwrap();
    let mut t = sample();
    cmd.apply(&mut t).unwrap();
    let e = t.element("text-2").unwrap();
    assert_eq!(e.node().rotation(), Rotation::R0);
    assert_eq!(e.size(), Size::<SizeRule>::fixed(10.0, 5.0));
    let ElementKind::Text(text) = e.kind() else {
        panic!("expected text")
    };
    assert_eq!(text.font, FontRef::default());
    assert_eq!(text.size, FontSize::FitBox { max: 72.0 });
}

fn all_commands() -> Vec<Command> {
    let other_tape = brother(24.0, Color::Yellow);
    let mut replacement = sample();
    replacement.name = "Other".into();
    replacement.elements.clear();
    vec![
        Command::AddElement {
            kind: ElementKind::Line(LineProps::default()),
            size: Size::<SizeRule>::fixed(10.0, 0.5),
            position: Some(Point::new(1.0, 2.0)),
            name: Some("Rule".into()),
            id: None,
            index: Some(1),
            parent: None,
        },
        Command::RemoveElement { id: "qr-1".into() },
        Command::DuplicateElement {
            id: "text-1".into(),
            new_id: None,
            dx: 3.0,
            dy: 0.0,
        },
        Command::SetPosition {
            id: "qr-1".into(),
            position: Point::new(0.5, 0.5),
        },
        Command::MoveElement {
            id: "text-1".into(),
            dx: 0.1,
            dy: 0.2,
        },
        Command::SetSize {
            id: "text-1".into(),
            size: Size {
                width: SizeRule::Hug(Limits {
                    min: Some(2.0),
                    max: None,
                }),
                height: SizeRule::Fixed(8.0),
            },
        },
        Command::UpdateElement {
            id: "text-1".into(),
            properties: props(json!({"content": "Hello {{ name }}", "size": 12.0, "rotation": 90})),
        },
        Command::UpdateElement {
            id: "qr-1".into(),
            properties: props(
                json!({"type": "barcode", "data": "{{ name }}", "symbology": "code39"}),
            ),
        },
        Command::ReplaceElementKind {
            id: "rect-1".into(),
            kind: ElementKind::Frame(FrameProps {
                fill: true,
                ..FrameProps::default()
            }),
        },
        Command::RenameElement {
            id: "qr-1".into(),
            name: Some("Code".into()),
        },
        Command::ReorderElement {
            id: "rect-1".into(),
            position: ZPosition::Front,
        },
        Command::ReorderElement {
            id: "text-1".into(),
            position: ZPosition::Back,
        },
        Command::ReorderElement {
            id: "text-1".into(),
            position: ZPosition::Index(1),
        },
        Command::AddField {
            field: Field::new("serial"),
            index: Some(0),
        },
        Command::UpdateField {
            name: "name".into(),
            properties: props(
                json!({"name": "person", "when_missing": null, "description": "Person"}),
            ),
        },
        Command::ReplaceField {
            name: "name".into(),
            field: Field {
                when_missing: WhenMissing::Empty,
                ..Field::new("name")
            },
        },
        Command::RemoveField {
            name: "name".into(),
        },
        Command::UpdateMedia {
            properties: props(json!({
                "size": 24, "length": {"mode": "auto", "min": 30},
                "margins": {"leading": 3}, "material": {"color": "yellow"},
                "system": {"half_cut": false}, "enforce": {"material": {"color": false}}
            })),
        },
        Command::SetMedia {
            media: other_tape.clone(),
        },
        Command::RenameTemplate {
            name: "Renamed".into(),
        },
        Command::DescribeTemplate {
            description: "New".into(),
        },
        Command::ConvertMedia { media: other_tape },
        Command::ReplaceTemplate {
            template: Box::new(replacement),
        },
        Command::Batch {
            commands: vec![
                Command::MoveElement {
                    id: "qr-1".into(),
                    dx: 1.0,
                    dy: 0.0,
                },
                Command::RemoveElement { id: "qr-1".into() },
                Command::RenameTemplate { name: "B".into() },
            ],
        },
    ]
}

#[test]
fn every_command_inverts_exactly() {
    let mut ops = std::collections::BTreeSet::new();
    for cmd in all_commands() {
        let original = sample();
        let mut t = original.clone();
        let inverse = cmd
            .apply(&mut t)
            .unwrap_or_else(|e| panic!("{}: {e}", cmd.op_name()));
        let after = to_json(&t);
        assert_ne!(
            after,
            to_json(&original),
            "{} changed nothing",
            cmd.op_name()
        );
        let redo = inverse.apply(&mut t).unwrap();
        assert_eq!(to_json(&t), to_json(&original), "{} inverse", cmd.op_name());
        redo.apply(&mut t).unwrap();
        assert_eq!(to_json(&t), after, "{} redo", cmd.op_name());

        // Commands survive JSON as an MCP client sends them.
        let wire: Command = serde_json::from_str(&serde_json::to_string(&cmd).unwrap()).unwrap();
        assert_eq!(wire, cmd);
        ops.insert(cmd.op_name());
    }
    assert_eq!(
        ops.len(),
        21,
        "every command variant outside the tree covered"
    );
}

#[test]
fn failing_command_leaves_template_unchanged() {
    let original = sample();
    let failing = [
        Command::RemoveElement { id: "nope".into() },
        Command::AddElement {
            kind: ElementKind::Qr(QrProps::default()),
            size: Size::<SizeRule>::fixed(1.0, 1.0),
            position: Some(Point::default()),
            name: None,
            id: Some("text-1".into()),
            index: None,
            parent: None,
        },
        Command::AddElement {
            kind: ElementKind::Qr(QrProps::default()),
            size: Size::<SizeRule>::fixed(1.0, 1.0),
            position: None,
            name: None,
            id: None,
            index: None,
            parent: None,
        },
        Command::SetSize {
            id: "qr-1".into(),
            size: Size::both(SizeRule::fill()),
        },
        Command::SetPosition {
            id: "qr-1".into(),
            position: Point::new(f64::NAN, 0.0),
        },
        Command::ReorderElement {
            id: "text-1".into(),
            position: ZPosition::Index(3),
        },
        Command::AddField {
            field: Field::new("bad name"),
            index: None,
        },
        Command::AddField {
            field: Field::new("name"),
            index: None,
        },
        Command::UpdateElement {
            id: "text-1".into(),
            properties: props(json!({"size": "huge"})),
        },
        Command::UpdateMedia {
            properties: props(json!({"resolution": 300})),
        },
        Command::UpdateMedia {
            properties: props(json!({"type": "label", "width": 50})),
        },
        Command::SetMedia {
            media: Media::Label(LabelMedia {
                width: f64::NAN,
                height: 10.0,
                margins: Padding::default(),
                corner_radius: 0.0,
                common: MediaCommon::default(),
            }),
        },
        Command::ConvertMedia {
            media: Media::Label(LabelMedia {
                width: 50.0,
                height: 30.0,
                margins: Padding::uniform(15.0),
                corner_radius: 0.0,
                common: MediaCommon::default(),
            }),
        },
        Command::Batch {
            commands: vec![
                Command::RenameTemplate { name: "B".into() },
                Command::RemoveElement { id: "qr-1".into() },
                Command::RemoveElement { id: "qr-1".into() },
            ],
        },
    ];
    for cmd in failing {
        let mut t = original.clone();
        let err = cmd.apply(&mut t).unwrap_err();
        assert!(err.to_string().starts_with('['), "{err}");
        assert_eq!(t, original, "{}", cmd.op_name());
    }
}

#[test]
fn error_messages() {
    let mut t = sample();
    let err = Command::RemoveElement {
        id: "text-4".into(),
    }
    .apply(&mut t)
    .unwrap_err();
    assert_eq!(err.to_string(), "[model error]: Unknown element `text-4`");
    let err = Command::Batch {
        commands: vec![Command::RemoveField { name: "x".into() }],
    }
    .apply(&mut t)
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Cannot apply batch step 0: [model error]: Unknown field `x`"
    );
}

#[test]
fn undo_redo_sequence() {
    let mut doc = Document::new(sample());
    let original = to_json(&doc.template);
    assert!(!doc.is_dirty());
    assert!(!doc.undo().unwrap());

    doc.execute(Command::MoveElement {
        id: "text-1".into(),
        dx: 1.0,
        dy: 0.0,
    })
    .unwrap();
    doc.execute(Command::AddElement {
        kind: ElementKind::Frame(FrameProps::default()),
        size: Size::<SizeRule>::fixed(2.0, 2.0),
        position: Some(Point::default()),
        name: None,
        id: None,
        index: None,
        parent: None,
    })
    .unwrap();
    let two = to_json(&doc.template);
    assert!(doc.is_dirty());
    assert_eq!(doc.revision(), 2);
    assert!(doc.template.node("frame-1").is_some());

    assert!(doc.undo().unwrap());
    assert!(doc.template.node("frame-1").is_none());
    assert!(doc.undo().unwrap());
    assert_eq!(to_json(&doc.template), original);
    assert!(!doc.is_dirty());
    assert!(!doc.can_undo());

    assert!(doc.redo().unwrap());
    assert!(doc.redo().unwrap());
    assert!(!doc.redo().unwrap());
    assert_eq!(to_json(&doc.template), two);
    assert_eq!(doc.template.node("frame-1").unwrap().id, "frame-1");
    assert_eq!(doc.revision(), 6);

    doc.mark_saved();
    assert!(doc.undo().unwrap());
    assert!(doc.is_dirty());
    // A new edit discards the redo stack holding the saved state.
    doc.execute(Command::RenameTemplate { name: "X".into() })
        .unwrap();
    assert!(!doc.can_redo());
    assert!(doc.is_dirty());
    assert!(doc.undo().unwrap());
    assert!(doc.is_dirty());
}

#[test]
fn bind_resolves_placeholders() {
    let t = sample();
    let bound = bind(&t, &data(json!({"name": "Grace Hopper", "extra": 1}))).unwrap();
    let ElementKind::Text(text) = kind(&bound.template, "text-1") else {
        panic!("expected text")
    };
    assert_eq!(text.content, "Grace Hopper");
    assert_eq!(bound.values.get("name"), Some(&json!("Grace Hopper")));
    assert!(bound.values.get("extra").is_none());

    // Falls back to the default.
    let bound = bind(&t, &Map::new()).unwrap();
    let ElementKind::Qr(qr) = kind(&bound.template, "qr-1") else {
        panic!("expected qr")
    };
    assert_eq!(qr.data, "Ada Lovelace");

    // Filters and non-string values.
    let mut t2 = t.clone();
    Command::UpdateElement {
        id: "text-1".into(),
        properties: props(json!({"content": "{{ name | upper }} #{{ n }}\n"})),
    }
    .apply(&mut t2)
    .unwrap();
    Command::AddField {
        field: Field::new("n"),
        index: None,
    }
    .apply(&mut t2)
    .unwrap();
    let bound = bind(&t2, &data(json!({"name": "ada", "n": 7}))).unwrap();
    let ElementKind::Text(p) = kind(&bound.template, "text-1") else {
        panic!("expected text")
    };
    assert_eq!(p.content, "ADA #7\n");
}

#[test]
fn bind_is_strict() {
    let mut t = sample();
    Command::UpdateElement {
        id: "text-1".into(),
        properties: props(json!({"content": "{{ name }} {{ nope }}"})),
    }
    .apply(&mut t)
    .unwrap();
    let err = bind(&t, &Map::new()).unwrap_err();
    assert!(
        matches!(err, ModelError::PlaceholderRender { ref element, .. } if element == "text-1"),
        "{err}"
    );
    assert!(
        err.to_string()
            .starts_with("[bind error]: Cannot render placeholders in `text-1`")
    );

    let mut t = sample();
    t.fields[0].when_missing = WhenMissing::Empty;
    let bound = bind(&t, &Map::new()).unwrap();
    assert_eq!(bound.values["name"], json!(""));
    assert!(bound.missing.is_empty() && bound.incomplete.is_empty());
}

/// Returns the sample with a required `name`, a required `n` and `content`
/// in `text-1`.
fn required_sample(content: &str) -> Template {
    let mut t = sample();
    t.fields[0].when_missing = WhenMissing::Required;
    t.fields.push(Field::new("n"));
    Command::UpdateElement {
        id: "text-1".into(),
        properties: props(json!({"content": content})),
    }
    .apply(&mut t)
    .unwrap();
    t
}

fn bound_text(bound: &stripsmith_model::BoundTemplate) -> &str {
    match kind(&bound.template, "text-1") {
        ElementKind::Text(p) => &p.content,
        _ => panic!("expected text"),
    }
}

#[test]
fn bind_puts_stand_ins_for_missing_values() {
    let t = required_sample("Till {{ name }}");
    for blank in [
        json!({}),
        json!({"name": null}),
        json!({"name": ""}),
        json!({"name": " \t"}),
    ] {
        let row = data(blank);
        assert_eq!(missing_fields(&t, &row), ["name", "n"]);
        let bound = bind(&t, &row).unwrap();
        assert_eq!(bound_text(&bound), "Till {{ name }}");
        // `n` is missing, but no element uses it.
        assert_eq!(bound.missing, ["name", "n"]);
        assert_eq!(bound.incomplete["text-1"], ["name"]);
        assert_eq!(bound.incomplete["qr-1"], ["name"]);
        assert_eq!(bound.incomplete.len(), 2);
    }
    // Any value that is not blank text counts.
    for value in [json!("Ada"), json!(0), json!(false)] {
        let row = data(json!({"name": value, "n": 1}));
        assert!(missing_fields(&t, &row).is_empty());
        let bound = bind(&t, &row).unwrap();
        assert!(bound.missing.is_empty() && bound.incomplete.is_empty());
    }
}

#[test]
fn bind_shows_source_where_stand_in_cannot_render() {
    let source = "{{ name }}: {{ n - 1 }}";
    let t = required_sample(source);
    let bound = bind(&t, &data(json!({"name": "Ada"}))).unwrap();
    assert_eq!(bound_text(&bound), source);
    assert_eq!(bound.incomplete["text-1"], ["n"]);

    // The same failure without a missing field stays an error.
    let err = bind(&t, &data(json!({"name": "Ada", "n": "x"}))).unwrap_err();
    assert!(matches!(err, ModelError::PlaceholderRender { .. }), "{err}");
    // So do errors the values have no part in.
    for (content, syntax) in [
        ("{{ n }} {{ nope }}", false),
        ("{{ n | nope }}", false),
        ("{{ n ", true),
    ] {
        let err = bind(&required_sample(content), &Map::new()).unwrap_err();
        assert_eq!(
            matches!(err, ModelError::PlaceholderSyntax { .. }),
            syntax,
            "{content}: {err}"
        );
    }
}

#[test]
fn placeholder_listing_per_element() {
    let t = sample();
    let map = template_placeholders(&t).unwrap();
    assert_eq!(map.len(), 2);
    assert!(map["text-1"].contains("name"));
    assert!(!map.contains_key("rect-1"));
}

#[test]
fn validation_checks() {
    let p = pt_p750w();

    // Outside printable area and invalid sizes.
    let mut t = sample();
    t.elements[1].position.y = 5.0; // qr bottom 14 mm > 9.88 mm
    t.elements[2].size.width = FreeRule::Fixed(0.0);
    t.elements[0].size.width = FreeRule::Fixed(60.0); // past content length of 50 mm
    let issues = validate(&t, &p, None);
    let outside: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::OutsidePrintableArea)
        .map(|i| i.element_id.as_deref().unwrap())
        .collect();
    assert_eq!(outside, ["rect-1", "qr-1"]);
    let invalid: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::InvalidSize)
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        invalid,
        ["[validation error]: Invalid width of `text-1`: 0.00 mm, expected positive"]
    );
    assert!(has_errors(&issues));

    // Unknown placeholder and bad syntax.
    let mut t = sample();
    if let ElementKind::Text(text) = &mut t.elements[2].node.kind {
        text.content = "{{ nope }}".into();
    }
    if let ElementKind::Qr(qr) = &mut t.elements[1].node.kind {
        qr.data = "{{ name ".into();
    }
    let c = codes(&validate(&t, &p, None));
    assert!(c.contains(&IssueCode::UnknownPlaceholder));
    assert!(c.contains(&IssueCode::InvalidPlaceholderSyntax));

    // A required field is no problem of the template.
    let mut t = sample();
    t.fields[0].when_missing = WhenMissing::Required;
    assert_eq!(codes(&validate(&t, &p, None)), []);

    // Unsupported tape width.
    let mut t = sample();
    tape_mut(&mut t).size = 13.0;
    assert!(codes(&validate(&t, &p, None)).contains(&IssueCode::UnsupportedTapeWidth));

    // Loaded tape mismatch names what to switch to.
    let t = sample();
    let loaded = Cassette::laminated(24.0, Color::Yellow, Color::Black);
    let issues = validate(&t, &p, Some(&loaded));
    let mismatches: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::TapeMismatch)
        .collect();
    assert_eq!(mismatches.len(), 1);
    assert_eq!(
        mismatches[0].to_string(),
        "[validation error]: Expected tape size 12 mm, loaded 24 mm: \
         switch to 12 mm laminated, black on white tape"
    );
    // The colour differs too: a warning that printing may override.
    let attributes: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::TapeAttributeMismatch)
        .collect();
    assert_eq!(attributes.len(), 1);
    assert_eq!(
        attributes[0].to_string(),
        "[validation warning]: Expected white tape, loaded yellow: \
         switch to 12 mm laminated, black on white tape or allow mismatch"
    );
    let mut loaded = Cassette::laminated(12.0, Color::White, Color::Black);
    loaded.material.r#type = MaterialType::NonLaminated;
    let issues = validate(&t, &p, Some(&loaded));
    assert!(!has_errors(&issues));
    assert!(codes(&issues).contains(&IssueCode::TapeAttributeMismatch));
    // HS 11.7 mm prints pins 31..97, 12 mm tape 29..99: a width mismatch.
    let mut loaded = Cassette::laminated(11.7, Color::White, Color::Black);
    loaded.material.r#type = MaterialType::HeatShrink;
    let mut any_media = t.clone();
    tape_mut(&mut any_media).common.enforce.material.r#type = false;
    let issues = validate(&any_media, &p, Some(&loaded));
    assert!(
        issues.iter().any(|i| i.code == IssueCode::TapeMismatch
            && i.message
                .starts_with("Expected tape size 12 mm, loaded 11.7 mm")),
        "{issues:?}"
    );
    let mut relaxed = t.clone();
    tape_mut(&mut relaxed).common.enforce.material.color = false;
    let loaded = Cassette::laminated(12.0, Color::Yellow, Color::Black);
    assert!(validate(&relaxed, &p, Some(&loaded)).is_empty());

    // Half cut on non-laminated media.
    let mut t = sample();
    tape_mut(&mut t).common.material.r#type = MaterialType::NonLaminated;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::HalfCutUnsupported]);
    assert_eq!(issues[0].severity, Severity::Warning);
    tape_mut(&mut t).common.system = Some(System::BrotherPtouch { half_cut: false });
    assert!(validate(&t, &p, None).is_empty());

    // Remaining checks: duplicates, properties, length, margins, device.
    let mut t = sample();
    t.elements[1].node.id = "rect-1".into();
    t.fields.push(t.fields[0].clone());
    if let ElementKind::Frame(r) = &mut t.elements[0].node.kind {
        r.stroke = Some(Stroke::new(-1.0));
    }
    tape_mut(&mut t).length = LabelLength::Fixed(2000.0);
    tape_mut(&mut t).margins.leading = 0.5;
    tape_mut(&mut t).common.resolution = 360;
    let c = codes(&validate(&t, &p, None));
    for code in [
        IssueCode::DuplicateElementId,
        IssueCode::DuplicateFieldName,
        IssueCode::InvalidProperty,
        IssueCode::LengthOutOfRange,
        IssueCode::MarginBelowMinimum,
        IssueCode::ResolutionMismatch,
        IssueCode::PrintableSizeMismatch,
    ] {
        assert!(c.contains(&code), "{code}");
    }
}

#[test]
fn convert_12_to_24_mm() {
    let p = pt_p750w();
    let t = sample();
    let mut converted = t.clone();
    let tape = Cassette::laminated(24.0, Color::White, Color::Black);
    let cmd = tape_command(&t, tape.clone(), 180, true).unwrap();
    let Command::ConvertMedia { media } = &cmd else {
        panic!("{cmd:?}")
    };
    let printable = media.as_tape().unwrap().printable.size;
    assert_eq!(printable, 18.06);
    let inverse = cmd.apply(&mut converted).unwrap();

    let s = 18.06 / 9.87;
    assert_eq!(cassette(&converted), tape);
    assert_eq!(
        converted.media.as_tape().unwrap().margins,
        t.media.as_tape().unwrap().margins
    );

    let qr = &converted.elements[1];
    assert!((qr.position.x - 0.5 * s).abs() < 1e-9);
    assert_eq!(qr.size.height, FreeRule::Fixed(9.0 * s));
    let ElementKind::Text(text) = kind(&converted, "text-1") else {
        panic!("expected text")
    };
    assert_eq!(text.size, FontSize::FitBox { max: 24.0 * s });
    let ElementKind::Frame(rect) = kind(&converted, "rect-1") else {
        panic!("expected frame")
    };
    assert!((rect.stroke.unwrap().width - 0.3 * s).abs() < 1e-12);
    assert!((rect.corner_radius - s).abs() < 1e-12);
    let LabelLength::Fixed(length) = converted.media.as_tape().unwrap().length else {
        panic!("expected fixed length")
    };
    assert!((length - (50.0 * s + 4.0)).abs() < 1e-9);

    // Layout that fit 12 mm fits 24 mm.
    assert!(validate(&converted, &p, Some(&tape)).is_empty());

    inverse.apply(&mut converted).unwrap();
    assert_eq!(converted, t);
}

#[test]
fn update_media_resolution_checks_and_undoes() {
    let mut t = sample();
    assert_eq!(t.media.resolution(), 180);
    let inverse = update_media(&mut t, json!({"resolution": 360}));
    assert_eq!(t.media.resolution(), 360);
    // 12 mm TZe is 150 pins at 360 dpi.
    assert_eq!(t.media.as_tape().unwrap().printable.size, 10.58);
    assert_eq!(
        inverse,
        Command::SetMedia {
            media: sample().media
        }
    );
    let err = Command::UpdateMedia {
        properties: props(json!({"resolution": 300})),
    }
    .apply(&mut t)
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Unsupported resolution 300 dpi, expected 180 or 360"
    );
    assert_eq!(t.media.resolution(), 360);
    inverse.apply(&mut t).unwrap();
    assert_eq!(t, sample());
}

#[test]
fn update_media_merges_and_fills_printable() {
    let mut t = sample();
    // Colours merge into the material; `type` there is no tag.
    update_media(&mut t, json!({"material": {"type": "fabric"}}));
    let m = t.media.material();
    assert_eq!(
        (&m.r#type, &m.color, &m.text_color),
        (&MaterialType::Fabric, &Color::White, &Color::Black)
    );
    update_media(&mut t, json!({"enforce": {"material": {"type": false}}}));
    let e = t.media.enforce();
    assert!(!e.material.r#type && e.material.color && e.size);

    // A new size takes the pin table's printable size, unless given.
    update_media(&mut t, json!({"size": 24}));
    assert_eq!(t.media.as_tape().unwrap().printable.size, 18.06);
    update_media(&mut t, json!({"size": 9, "printable": {"size": 7}}));
    assert_eq!(t.media.as_tape().unwrap().printable.size, 7.0);
    // Generic tape keeps its printable size.
    update_media(&mut t, json!({"system": null, "size": 12}));
    assert_eq!(t.media.as_tape().unwrap().printable.size, 7.0);
    assert_eq!(t.media.system(), None);
    // Tubes have their own pin table.
    update_media(
        &mut t,
        json!({"system": {"type": "brother_ptouch"}, "size": 17.7,
               "material": {"type": "heat_shrink"}}),
    );
    assert_eq!(t.media.as_tape().unwrap().printable.size, 14.95);
    // `null` resets a key to its default.
    update_media(&mut t, json!({"margins": null}));
    assert_eq!(t.media.as_tape().unwrap().margins, TapeMargins::default());
}

/// A changed `type` starts from the defaults of the new variant, and the
/// inverse restores the old media exactly.
#[test]
fn update_media_changes_type_and_undoes() {
    let original = sample();
    let mut t = original.clone();
    let inverse = update_media(
        &mut t,
        json!({"type": "label", "width": 62, "height": 29, "corner_radius": 2}),
    );
    let Media::Label(l) = &t.media else {
        panic!("{:?}", t.media)
    };
    assert_eq!((l.width, l.height, l.corner_radius), (62.0, 29.0, 2.0));
    assert_eq!(l.common, MediaCommon::default());
    assert_eq!(
        codes(&validate(&t, &pt_p750w(), None)),
        [IssueCode::UnsupportedMedia]
    );
    let redo = inverse.apply(&mut t).unwrap();
    assert_eq!(t, original);
    redo.apply(&mut t).unwrap();
    assert_eq!(t.media.type_name(), "label");

    // Back to tape: Brother tape takes the printable size of the table.
    update_media(
        &mut t,
        json!({"type": "tape", "size": 12, "system": {"type": "brother_ptouch"}}),
    );
    let tape = t.media.as_tape().unwrap();
    assert_eq!(tape.printable.size, 9.87);
    // Generic tape needs it.
    let err = Command::UpdateMedia {
        properties: props(json!({"type": "label", "width": 1, "height": 1})),
    }
    .apply(&mut t)
    .and_then(|_| {
        Command::UpdateMedia {
            properties: props(json!({"type": "tape", "size": 12})),
        }
        .apply(&mut t)
    })
    .unwrap_err();
    assert!(
        err.to_string().contains("missing field `printable`"),
        "{err}"
    );
}

#[test]
fn convert_media_scales_by_printable_across() {
    let t = sample();
    // To a 24 mm wide band of a vertical label: 2 mm margins each side.
    let label = Media::Label(LabelMedia {
        width: 28.0,
        height: 60.0,
        margins: Padding::uniform(2.0),
        corner_radius: 0.0,
        common: MediaCommon {
            orientation: Orientation::Vertical,
            ..MediaCommon::default()
        },
    });
    let mut converted = t.clone();
    let inverse = Command::ConvertMedia {
        media: label.clone(),
    }
    .apply(&mut converted)
    .unwrap();
    assert_eq!(converted.media, label);
    let s = 24.0 / 9.87;
    let qr = &converted.elements[1];
    assert_eq!(qr.size.height, FreeRule::Fixed(9.0 * s));
    inverse.apply(&mut converted).unwrap();
    assert_eq!(converted, t);
}

/// The template's resolution picks the reference pin table: 12 mm TZe is
/// 70 pins at 180 dpi and 150 pins at 360 dpi.
#[test]
fn reference_profile_follows_dpi() {
    let mut t = sample();
    let p180 = t.reference_profile().unwrap();
    assert_eq!(p180.id, PT_P750W_ID);
    tape_mut(&mut t).common.resolution = 360;
    let p360 = t.reference_profile().unwrap();
    assert_eq!(p360.dpi(), 360);
    let h = p360.printable_height_for(&cassette(&t)).unwrap();
    assert!((h - 150.0 * 25.4 / 360.0).abs() < 1e-9);
    // 36 mm only exists at 360 dpi; at 180 dpi validation reports it.
    tape_mut(&mut t).size = 36.0;
    assert!(t.reference_profile().unwrap().supports_tape(&cassette(&t)));
    tape_mut(&mut t).common.resolution = 180;
    let p = t.reference_profile().unwrap();
    assert!(codes(&validate(&t, &p, None)).contains(&IssueCode::UnsupportedTapeWidth));
    tape_mut(&mut t).common.resolution = 300;
    assert!(t.reference_profile().is_none());
    // Media of no printer system take the first profile of their
    // resolution.
    tape_mut(&mut t).common.resolution = 360;
    tape_mut(&mut t).common.system = None;
    assert_eq!(t.reference_profile().unwrap().dpi(), 360);
}

/// A 360 dpi template printed on a 180 dpi printer warns and validates
/// against the printer's pin table: content beyond its printable height
/// is an error.
#[test]
fn printing_at_other_resolution_warns() {
    let mut t = sample();
    update_media(&mut t, json!({"resolution": 360}));
    let p750w = pt_p750w();
    let issues = validate(&t, &p750w, Some(&cassette(&t)));
    let mismatch: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::ResolutionMismatch)
        .collect();
    assert_eq!(mismatch.len(), 1);
    assert_eq!(mismatch[0].severity, Severity::Warning);
    assert_eq!(
        mismatch[0].to_string(),
        "[validation warning]: Template designed for 360 dpi, printer prints at 180 dpi"
    );
    assert!(!has_errors(&issues));
    // 10.58 mm printable at 360 dpi, 9.87 mm at 180 dpi.
    let qr = t.elements.iter().position(|e| e.node.id == "qr-1").unwrap();
    t.elements[qr].position.y = 0.0;
    t.elements[qr].size.height = FreeRule::Fixed(10.5);
    let p900 = t.reference_profile().unwrap();
    assert!(!has_errors(&validate(&t, &p900, None)));
    assert!(codes(&validate(&t, &p750w, None)).contains(&IssueCode::OutsidePrintableArea));
}

#[test]
fn tape_command_uses_template_resolution() {
    let mut t = sample();
    update_media(&mut t, json!({"resolution": 360}));
    let tape = Cassette::laminated(24.0, Color::White, Color::Black);
    let Command::ConvertMedia { media } = tape_command(&t, tape, 360, true).unwrap() else {
        panic!("expected convert_media")
    };
    let converted = convert_media(&t, &media).unwrap();
    // 12 mm is 150 pins and 24 mm 320 pins at 360 dpi.
    assert_eq!(media.as_tape().unwrap().printable.size, 22.57);
    let s = 22.57 / 10.58;
    let FreeRule::Fixed(h) = converted.elements[1].size.height else {
        panic!("expected fixed height");
    };
    assert!((h - 9.0 * s).abs() < 1e-9);
    // 36 mm has no pin table at 180 dpi: the printable size stays, no
    // scaling.
    let wide = Cassette::laminated(36.0, Color::White, Color::Black);
    let Command::SetMedia { media } = tape_command(&sample(), wide.clone(), 180, true).unwrap()
    else {
        panic!("expected set_media")
    };
    assert_eq!(media.as_tape().unwrap().printable.size, 9.87);
    assert_eq!(
        TapeMedia::brother(wide, 180).unwrap_err().to_string(),
        "[model error]: Unsupported tape size 36 mm at 180 dpi"
    );
    // Label media have no cassette.
    let mut label = sample();
    update_media(
        &mut label,
        json!({"type": "label", "width": 50, "height": 30}),
    );
    assert_eq!(
        tape_command(&label, Cassette::default(), 180, true)
            .unwrap_err()
            .to_string(),
        "[media error]: Unsupported media `label`, expected `tape`"
    );
}

/// Adapting to a 360 dpi printer with 24 mm tape: the resolution first,
/// then the tape scaled at 360 dpi, one batch that undoes in one step.
#[test]
fn adapt_to_printer_sets_resolution_then_converts() {
    let t = sample();
    let p900w = device_profile("brother-pt-p900w").unwrap();
    let tape = Cassette::laminated(24.0, Color::Yellow, Color::Black);
    let cmd = adapt_to_printer(&t, &tape, &p900w, true).unwrap().unwrap();
    let Command::Batch { commands } = &cmd else {
        panic!("{cmd:?}")
    };
    assert!(matches!(
        commands[..],
        [Command::SetMedia { .. }, Command::ConvertMedia { .. }]
    ));
    let mut adapted = t.clone();
    let inverse = cmd.apply(&mut adapted).unwrap();
    assert_eq!(
        (adapted.media.resolution(), cassette(&adapted)),
        (360, tape.clone())
    );
    // 12 mm is 150 pins and 24 mm 320 pins at 360 dpi.
    let FreeRule::Fixed(h) = adapted.elements[1].size.height else {
        panic!("expected fixed height");
    };
    assert!((h - 9.0 * 22.57 / 10.58).abs() < 1e-9);
    inverse.apply(&mut adapted).unwrap();
    assert_eq!(adapted, t);

    // Scale layout off: the tape only.
    let cmd = adapt_to_printer(&t, &tape, &p900w, false).unwrap().unwrap();
    let Command::Batch { commands } = &cmd else {
        panic!("{cmd:?}")
    };
    assert!(matches!(
        commands[..],
        [Command::SetMedia { .. }, Command::SetMedia { .. }]
    ));
}

#[test]
fn adapt_to_printer_at_same_dpi_changes_tape_only() {
    let t = sample();
    let p750w = pt_p750w();
    let narrow = Cassette::laminated(9.0, Color::Yellow, Color::Black);
    let mut narrow_media = t.media.clone();
    let tape = narrow_media.as_tape_mut().unwrap();
    tape.size = 9.0;
    tape.printable.size = 7.05;
    tape.common.material.color = Color::Yellow;
    assert_eq!(
        adapt_to_printer(&t, &narrow, &p750w, true).unwrap(),
        Some(Command::Batch {
            commands: vec![Command::ConvertMedia {
                media: narrow_media.clone()
            }]
        })
    );
    // Same width, other colour: the printable size stays, no scaling.
    let yellow = Cassette::laminated(12.0, Color::Yellow, Color::Black);
    let Some(Command::Batch { commands }) = adapt_to_printer(&t, &yellow, &p750w, true).unwrap()
    else {
        panic!("expected batch")
    };
    assert!(matches!(commands[..], [Command::SetMedia { .. }]));
    assert_eq!(
        tape_command(&t, narrow, 180, false).unwrap(),
        Command::SetMedia {
            media: narrow_media
        }
    );
}

#[test]
fn adapt_to_printer_matching_tape() {
    let t = sample();
    assert_eq!(
        adapt_to_printer(&t, &cassette(&t), &pt_p750w(), true).unwrap(),
        None
    );
    // Same tape on a 360 dpi printer: the resolution only.
    let p900w = device_profile("brother-pt-p900w").unwrap();
    let mut at360 = t.media.clone();
    let tape = at360.as_tape_mut().unwrap();
    tape.common.resolution = 360;
    tape.printable.size = 10.58;
    assert_eq!(
        adapt_to_printer(&t, &cassette(&t), &p900w, true).unwrap(),
        Some(Command::Batch {
            commands: vec![Command::SetMedia { media: at360 }]
        })
    );
}

#[test]
fn schemas_describe_types() {
    let template = serde_json::to_value(template_schema()).unwrap();
    assert!(template["properties"]["elements"].is_object());
    let command = serde_json::to_string(&command_schema()).unwrap();
    for op in [
        "add_element",
        "convert_media",
        "update_media",
        "set_media",
        "update_element",
        "batch",
    ] {
        assert!(command.contains(op), "{op}");
    }
}

#[test]
fn catalogue_covers_sample_tape() {
    let p = pt_p750w();
    let t = sample();
    assert!(p.catalogue_for_width(12.0).any(|c| *c == cassette(&t)));
}

#[test]
fn heat_shrink_templates() {
    let p = pt_p750w();
    let mut tube = Cassette::laminated(17.7, Color::White, Color::Black);
    tube.material.r#type = MaterialType::HeatShrink;
    let mut t = sample();
    t.elements.clear();
    update_media(
        &mut t,
        json!({"size": 17.7, "material": {"type": "heat_shrink"}}),
    );
    assert_eq!(cassette(&t), tube);
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::HalfCutUnsupported]);
    assert_eq!(
        issues[0].to_string(),
        "[validation warning]: Cannot half cut heat-shrink 2:1 tube: full cut only, disable half cut"
    );

    update_media(&mut t, json!({"system": {"half_cut": false}}));
    assert!(validate(&t, &p, None).is_empty());
    tape_mut(&mut t).length = LabelLength::Fixed(600.0);
    assert_eq!(
        codes(&validate(&t, &p, None)),
        [IssueCode::LengthOutOfRange]
    );

    // 17.7 mm exists only as a tube.
    let mut flat = t.clone();
    tape_mut(&mut flat).length = LabelLength::Fixed(30.0);
    tape_mut(&mut flat).common.material.r#type = MaterialType::Laminated;
    let issues = validate(&flat, &p, None);
    assert_eq!(codes(&issues), [IssueCode::UnsupportedTapeWidth]);
    assert_eq!(
        issues[0].message,
        "Unsupported tape width 17.7 mm for Brother PT-P750W"
    );

    // HS 3:1 9.0 mm and 9 mm tape differ in printable height.
    let mut hs3 = Cassette::laminated(9.0, Color::White, Color::Black);
    hs3.material.r#type = MaterialType::HeatShrink3To1;
    let flat9 = Cassette::laminated(9.0, Color::White, Color::Black);
    assert!((p.printable_height_for(&hs3).unwrap() - 44.0 * 25.4 / 180.0).abs() < 1e-9);
    assert!((p.printable_height_for(&flat9).unwrap() - 50.0 * 25.4 / 180.0).abs() < 1e-9);
    assert!(p.catalogue_for_width(17.7).any(|c| *c == tube));
}

#[test]
fn history_labels_move_between_stacks() {
    let mut doc = Document::new(sample());
    doc.execute_labelled(
        Command::RenameTemplate { name: "A".into() },
        Some("AI: rename".into()),
    )
    .unwrap();
    doc.execute(Command::RenameTemplate { name: "B".into() })
        .unwrap();
    assert_eq!(doc.undo_label(), None);
    assert!(doc.undo().unwrap());
    assert_eq!(doc.undo_label(), Some("AI: rename"));
    assert_eq!(doc.redo_label(), None);
    assert!(doc.undo().unwrap());
    assert_eq!(doc.undo_label(), None);
    assert_eq!(doc.redo_label(), Some("AI: rename"));
    assert!(doc.redo().unwrap());
    assert_eq!(doc.undo_label(), Some("AI: rename"));
    assert_eq!(doc.template.name, "A");
}

#[test]
fn qr_size_properties() {
    // Absent keys take the defaults, which are not written back.
    let t = sample();
    let ElementKind::Qr(qr) = kind(&t, "qr-1") else {
        panic!("expected qr")
    };
    assert_eq!(qr.quiet_zone, QR_STANDARD_QUIET_ZONE);
    assert_eq!(qr.module_size, ModuleSize::FitBox);
    let v = to_json(&t);
    assert!(v["elements"][1]["kind"].get("quiet_zone").is_none());
    assert!(v["elements"][1]["kind"].get("module_size").is_none());

    let mut t = sample();
    let cmd = Command::UpdateElement {
        id: "qr-1".into(),
        properties: props(json!({"quiet_zone": 2, "module_size": 3})),
    };
    cmd.apply(&mut t).unwrap();
    let v = to_json(&t);
    assert_eq!(v["elements"][1]["kind"]["quiet_zone"], 2);
    assert_eq!(v["elements"][1]["kind"]["module_size"], 3);
    assert!(validate(&t, &pt_p750w(), None).is_empty());

    let cmd = Command::UpdateElement {
        id: "qr-1".into(),
        properties: props(json!({"quiet_zone": 5})),
    };
    cmd.apply(&mut t).unwrap();
    let issues = validate(&t, &pt_p750w(), None);
    let messages: Vec<String> = issues.iter().map(ToString::to_string).collect();
    assert_eq!(
        messages,
        ["[validation error]: Invalid quiet zone 5 in `qr-1`, expected 0 to 4 modules"]
    );

    // A module size out of range does not parse.
    for dots in [0, 9] {
        let err = Command::UpdateElement {
            id: "qr-1".into(),
            properties: props(json!({ "module_size": dots })),
        }
        .apply(&mut t)
        .unwrap_err();
        assert!(
            err.to_string()
                .contains(&format!("invalid module size {dots}, expected 1 to 8 dots")),
            "{err}"
        );
    }

    let schema = serde_json::to_string(&template_schema()).unwrap();
    assert!(schema.contains("quiet_zone") && schema.contains("module_size"));
}

#[test]
fn symbology_names_and_hints() {
    assert_eq!(Symbology::Ean13.name(), "EAN-13");
    assert_eq!(
        Symbology::Ean13.format_hint(),
        "12 digits (check digit added) or 13 with check digit"
    );
}

#[test]
fn printable_height_messages_match_reported_height() {
    let p = pt_p750w();
    let mut t = sample();
    update_media(&mut t, json!({"size": 9}));
    t.elements.truncate(1);
    let reported = p.reported_height_for(&cassette(&t)).unwrap();
    assert_eq!(t.media.as_tape().unwrap().printable.size, reported);
    assert_eq!(reported, 7.05);

    // A box ending exactly at the reported height passes.
    t.elements[0].size.height = FreeRule::Fixed(reported);
    assert!(validate(&t, &p, None).is_empty());

    // The nominal 7.1 mm lies past the pins; the message rounds the edge
    // up and the limit down.
    t.elements[0].size.height = FreeRule::Fixed(7.1);
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::OutsidePrintableArea]);
    assert_eq!(
        issues[0].message,
        "Outside printable area: `rect-1` bottom edge at 7.10 mm, printable height 7.05 mm"
    );
    t.elements[0].size.height = FreeRule::Fixed(7.0556);
    let issues = validate(&t, &p, None);
    assert!(
        issues[0]
            .message
            .ends_with("bottom edge at 7.06 mm, printable height 7.05 mm"),
        "{}",
        issues[0].message
    );

    // Past a lower limit the value rounds down.
    t.elements[0].size.height = FreeRule::Fixed(5.0);
    t.elements[0].position.y = -0.001;
    let issues = validate(&t, &p, None);
    assert!(issues[0].message.ends_with("top edge at -0.01 mm"));
}

#[test]
fn media_validation() {
    let p = pt_p750w();

    // A hand-edited printable size of Brother tape warns.
    let mut t = sample();
    tape_mut(&mut t).printable.size = 9.5;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::PrintableSizeMismatch]);
    assert_eq!(
        issues[0].to_string(),
        "[validation warning]: Unexpected printable size 9.5 mm for 12 mm tape at 180 dpi, \
         expected 9.87 mm"
    );
    // The unrounded pin table value passes too.
    tape_mut(&mut t).printable.size = 70.0 * 25.4 / 180.0;
    assert!(validate(&t, &p, None).is_empty());
    // Generic tape has no table to compare with, and does not print.
    tape_mut(&mut t).printable.size = 9.95;
    tape_mut(&mut t).common.system = None;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::UnsupportedMedia]);
    assert_eq!(
        issues[0].message,
        "Missing media system, expected `brother_ptouch`"
    );

    // Tape dimensions.
    let mut t = sample();
    t.elements.clear();
    let tape = tape_mut(&mut t);
    tape.printable.size = 13.0;
    tape.margins.trailing = -1.0;
    let messages: Vec<String> = validate(&t, &p, None)
        .into_iter()
        .filter(|i| i.code == IssueCode::InvalidMedia)
        .map(|i| i.message)
        .collect();
    assert_eq!(
        messages,
        [
            "Invalid media printable size 13 mm, expected at most tape size 12 mm",
            "Invalid media trailing margin -1 mm, expected non-negative",
        ]
    );

    // A resolution without pin table, as `set_media` may store.
    let mut t = sample();
    let mut media = t.media.clone();
    media.common_mut().unwrap().resolution = 300;
    Command::SetMedia { media }.apply(&mut t).unwrap();
    let issues = validate(&t, &p, None);
    assert!(
        issues.iter().any(|i| i.code == IssueCode::UnsupportedMedia
            && i.message == "Unsupported resolution 300 dpi, expected 180 or 360"),
        "{issues:#?}"
    );

    // Labels: positive size, margins smaller than the size; the canvas
    // inside the margins bounds the content.
    let mut t = sample();
    update_media(
        &mut t,
        json!({"type": "label", "width": 30, "height": 0,
               "margins": {"left": 20, "right": 10}, "corner_radius": -1}),
    );
    let issues = validate(&t, &p, None);
    let messages: Vec<&str> = issues
        .iter()
        .filter(|i| i.code == IssueCode::InvalidMedia)
        .map(|i| i.message.as_str())
        .collect();
    assert_eq!(
        messages,
        [
            "Invalid media margins across width: 30 mm, expected less than 30 mm",
            "Invalid media height 0 mm, expected positive",
            "Invalid media corner radius -1 mm, expected non-negative",
        ]
    );
    assert!(codes(&issues).contains(&IssueCode::UnsupportedMedia));
    update_media(
        &mut t,
        json!({"width": 60, "height": 10, "margins": {"left": 2, "right": 2, "top": 1, "bottom": 1},
               "corner_radius": 1}),
    );
    let issues = validate(&t, &p, None);
    assert_eq!(
        issues[0].message,
        "Unsupported media `label`, expected `tape`"
    );
    assert!(
        issues[1..]
            .iter()
            .all(|i| i.code == IssueCode::OutsidePrintableArea),
        "{issues:#?}"
    );
    assert_eq!(
        issues[1].message,
        "Outside printable area: `rect-1` bottom edge at 9.80 mm, printable height 8.00 mm"
    );
}

/// Page media validate their own dimensions and the content area, without
/// the tape checks; tape commands refuse them.
#[test]
fn page_media_validation() {
    let p = pt_p750w();
    let mut t = sample();
    t.elements.clear();
    let a4 = PageSize::from_pwg("iso_a4_210x297mm").unwrap();
    Command::SetMedia {
        media: Media::page(a4),
    }
    .apply(&mut t)
    .unwrap();
    assert!(
        validate(&t, &p, None).is_empty(),
        "{:#?}",
        validate(&t, &p, None)
    );
    // `update_media` switches type by merge patch, keys of the old type
    // dropped.
    let mut tape = sample();
    tape.elements.clear();
    update_media(
        &mut tape,
        json!({"type": "page", "width": 210, "height": 297}),
    );
    assert_eq!(tape.media, t.media);
    assert!(tape_command(&t, cassette(&sample()), 180, false).is_err());

    // The content area bounds stored boxes as on tape.
    let mut far = sample();
    far.media = t.media.clone();
    let id = far.elements[0].node.id.clone();
    far.elements[0].position = Point::new(195.0, 0.0);
    let issues = validate(&far, &p, None);
    assert_eq!(codes(&issues), [IssueCode::OutsidePrintableArea]);
    assert_eq!(issues[0].element_id.as_deref(), Some(id.as_str()));

    let mut t = sample();
    t.elements.clear();
    t.media = serde_json::from_value(json!({"type": "page", "width": 100, "height": -1,
        "margins": {"left": 60, "right": 40, "top": 0, "bottom": -2}}))
    .unwrap();
    let messages: Vec<String> = validate(&t, &p, None)
        .into_iter()
        .map(|i| i.message)
        .collect();
    assert_eq!(
        messages,
        [
            "Invalid media margins across width: 100 mm, expected less than 100 mm",
            "Invalid media height -1 mm, expected positive",
            "Invalid media margin -2 mm, expected non-negative",
        ]
    );
}

/// A label sheet validates its own dimensions and the usable area of one
/// label.
#[test]
fn label_sheet_validation() {
    let p = pt_p750w();
    let messages = |media: Value| -> Vec<String> {
        let mut t = sample();
        t.elements.clear();
        t.media = serde_json::from_value(media).unwrap();
        validate(&t, &p, None)
            .into_iter()
            .map(|i| i.message)
            .collect()
    };
    assert_eq!(
        messages(json!({"type": "label_sheet", "width": 210, "height": 297,
            "columns": 3, "rows": 8, "label_margins": {"left": 5, "right": 5}})),
        [""; 0]
    );
    assert_eq!(
        messages(json!({"type": "label_sheet", "width": 0, "height": 100,
            "columns": 2, "rows": 3, "gap": {"y": 45},
            "sheet_margins": {"top": 10}})),
        [
            "Invalid media width 0 mm, expected positive",
            "Invalid media sheet margins and gaps across height: 100 mm, expected less than 100 mm",
        ]
    );
    assert_eq!(
        messages(json!({"type": "label_sheet", "width": 100, "height": 100,
            "columns": 2, "rows": 1, "gap": {"x": -2, "y": -1},
            "sheet_margins": {"left": -3}, "label_margins": {"top": 50, "bottom": 60, "right": -4}})),
        [
            "Invalid media label margins across height: 110 mm, expected less than label height 100 mm",
            "Invalid media horizontal gap -2 mm, expected non-negative",
            "Invalid media vertical gap -1 mm, expected non-negative",
            "Invalid media sheet margin -3 mm, expected non-negative",
            "Invalid media label margin -4 mm, expected non-negative",
        ]
    );

    // The usable area of one label bounds stored boxes.
    let mut far = sample();
    far.media = serde_json::from_value(json!({"type": "label_sheet",
        "width": 210, "height": 297, "columns": 1, "rows": 2}))
    .unwrap();
    far.elements[0].position = Point::new(0.0, 140.0);
    let issues = validate(&far, &p, None);
    assert_eq!(codes(&issues), [IssueCode::OutsidePrintableArea]);
}

#[test]
fn update_media_of_label_sheets() {
    let mut t = sample();
    let original = t.clone();
    let inverse = update_media(
        &mut t,
        json!({"type": "page", "width": 210, "height": 297, "resolution": 600}),
    );
    inverse.apply(&mut t).unwrap();
    assert_eq!(t, original);
    update_media(
        &mut t,
        json!({"type": "page", "width": 210, "height": 297, "resolution": 600}),
    );

    // Another type starts from the patch alone: the grid is required, and
    // the paper's resolution falls back to the default.
    let page = t.clone();
    let err = Command::UpdateMedia {
        properties: props(json!({"type": "label_sheet", "columns": 3, "rows": 8})),
    }
    .apply(&mut t)
    .unwrap_err();
    assert!(err.to_string().contains("missing field `width`"), "{err}");
    assert_eq!(t, page);
    update_media(
        &mut t,
        json!({"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}),
    );
    let sheet = |t: &Template| t.media.as_label_sheet().unwrap().clone();
    let mut expected = sheet(&t);
    assert_eq!(expected.paper.resolution, 300);
    assert!(expected.label_margins.is_zero());

    update_media(&mut t, json!({"columns": 4}));
    update_media(&mut t, json!({"sheet_margins": {"top": 10}}));
    let before_gap = t.clone();
    let inverse = update_media(&mut t, json!({"gap": {"x": 2.5}}));
    expected.columns = 4.try_into().unwrap();
    expected.sheet_margins.top = 10.0;
    expected.gap.x = 2.5;
    assert_eq!(sheet(&t), expected);
    inverse.apply(&mut t).unwrap();
    assert_eq!(t, before_gap);
    update_media(&mut t, json!({"sheet_margins": null}));
    assert!(sheet(&t).sheet_margins.is_zero());

    // One patch turns the sheet as [`LabelSheetMedia::turned`] does.
    update_media(
        &mut t,
        json!({"gap": {"x": 2, "y": 1},
               "sheet_margins": {"left": 1, "right": 2, "top": 3, "bottom": 4},
               "label_margins": {"left": 5, "right": 6, "top": 7, "bottom": 8}}),
    );
    let turned = sheet(&t).turned();
    update_media(
        &mut t,
        json!({"width": 297, "height": 210, "columns": 8, "rows": 4,
               "gap": {"x": 1, "y": 2},
               "sheet_margins": {"left": 3, "right": 4, "top": 2, "bottom": 1},
               "label_margins": {"left": 7, "right": 8, "top": 6, "bottom": 5}}),
    );
    assert_eq!(sheet(&t), turned);

    for (patch, reason) in [
        (json!({"columns": 0}), "expected a nonzero u32"),
        (json!({"rows": null}), "missing field `rows`"),
        (json!({"margins": {"top": 1}}), "unknown field `margins`"),
        (json!({"resolution": 0}), "Invalid resolution"),
    ] {
        let before = t.clone();
        let err = Command::UpdateMedia {
            properties: props(patch),
        }
        .apply(&mut t)
        .unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
        assert_eq!(t, before);
    }
    assert!(tape_command(&t, cassette(&sample()), 180, false).is_err());
}

/// The layout scales with the usable size of one label across the feed of
/// the sheet.
#[test]
fn convert_media_to_label_sheet() {
    let t = sample();
    let media: Media = serde_json::from_value(json!({"type": "label_sheet",
        "width": 210, "height": 297, "columns": 3, "rows": 8,
        "label_margins": {"left": 5, "right": 5}}))
    .unwrap();
    assert_eq!(media.printable_across(), 60.0);
    let out = convert_media(&t, &media).unwrap();
    let s = 60.0 / t.media.printable_across();
    let (a, b) = (t.elements[0].position, out.elements[0].position);
    assert!((b.x - a.x * s).abs() < 1e-9 && (b.y - a.y * s).abs() < 1e-9);
}

#[test]
fn messages_show_values_with_at_most_two_decimals() {
    let p = pt_p750w();
    let mut t = sample();
    let id = t.elements[0].node.id.clone();
    let ElementKind::Frame(frame) = &mut t.elements[0].node.kind else {
        panic!("sample starts with a frame");
    };
    frame.stroke = Some(Stroke::new(-0.333333));
    let tape = tape_mut(&mut t);
    tape.size = 11.999999;
    tape.printable.size = 13.0;
    tape.margins.trailing = -1.004;
    let messages: Vec<String> = validate(&t, &p, None)
        .into_iter()
        .filter(|i| matches!(i.code, IssueCode::InvalidMedia | IssueCode::InvalidProperty))
        .map(|i| i.message)
        .collect();
    assert_eq!(
        messages,
        [
            "Invalid media printable size 13 mm, expected at most tape size 12 mm".to_owned(),
            "Invalid media trailing margin -1 mm, expected non-negative".to_owned(),
            format!("Invalid stroke width -0.33 in `{id}`, expected positive"),
        ]
    );
    let mismatch = TapeMismatch::Size {
        expected: 11.999999,
        loaded: 3.5,
    };
    assert_eq!(
        mismatch.to_string(),
        "Expected tape size 12 mm, loaded 3.5 mm"
    );
}
