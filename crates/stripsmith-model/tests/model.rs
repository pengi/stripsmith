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
    let issues = validate(&t, &pt_p750w(), Some(&t.tape));
    assert!(issues.is_empty(), "{issues:#?}");
}

#[test]
fn unknown_keys_rejected() {
    let bad = SAMPLE.replace("\"ecc\": \"medium\"", "\"ecc\": \"medium\", \"colour\": 1");
    assert!(serde_json::from_str::<Template>(&bad).is_err());
}

#[test]
fn minimal_element_json_uses_defaults() {
    let cmd: Command = serde_json::from_value(json!({
        "op": "add_element",
        "kind": {"type": "text", "content": "Hi"},
        "bounds": {"x": 0, "y": 0, "w": 10, "h": 5}
    }))
    .unwrap();
    let mut t = sample();
    cmd.apply(&mut t).unwrap();
    let e = t.element("text-2").unwrap();
    assert_eq!(e.bounds.rotation, Rotation::R0);
    let ElementKind::Text(text) = &e.kind else {
        panic!("expected text")
    };
    assert_eq!(text.font, FontRef::default());
}

fn all_commands() -> Vec<Command> {
    let other_tape = TapeSpec::laminated(24.0, Color::Yellow, Color::Black);
    let mut replacement = sample();
    replacement.name = "Other".into();
    replacement.elements.clear();
    vec![
        Command::AddElement {
            kind: ElementKind::Line(LineProps::default()),
            bounds: Bounds::new(1.0, 2.0, 10.0, 0.5),
            name: Some("Rule".into()),
            id: None,
            index: Some(1),
            parent: None,
        },
        Command::RemoveElement { id: "qr-1".into() },
        Command::DuplicateElement {
            id: "text-1".into(),
            new_id: None,
            dx_mm: 3.0,
            dy_mm: 0.0,
        },
        Command::SetBounds {
            id: "qr-1".into(),
            bounds: Bounds {
                rotation: Rotation::R90,
                ..Bounds::new(0.5, 0.5, 9.0, 9.0)
            },
        },
        Command::MoveElement {
            id: "text-1".into(),
            dx_mm: 0.1,
            dy_mm: 0.2,
        },
        Command::UpdateElement {
            id: "text-1".into(),
            properties: props(
                json!({"content": "Hello {{ name }}", "size": {"mode": "points", "pt": 12.0}}),
            ),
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
            properties: props(json!({"name": "person", "default": null, "label": "Person"})),
        },
        Command::ReplaceField {
            name: "name".into(),
            field: Field {
                required: false,
                ..Field::new("name")
            },
        },
        Command::RemoveField {
            name: "name".into(),
        },
        Command::SetTape {
            tape: other_tape.clone(),
        },
        Command::SetRequirements {
            requirements: Requirements {
                enforce_tape_color: false,
                ..Requirements::default()
            },
        },
        Command::SetLength {
            length: LabelLength::Auto { min_mm: 30.0 },
        },
        Command::SetMargins {
            margins: Margins {
                leading_mm: 3.0,
                trailing_mm: 4.0,
            },
        },
        Command::SetHalfCut { enabled: false },
        Command::SetDpi { dpi: 360 },
        Command::RenameTemplate {
            name: "Renamed".into(),
        },
        Command::DescribeTemplate {
            description: "New".into(),
        },
        Command::ConvertToTape { tape: other_tape },
        Command::ReplaceTemplate {
            template: Box::new(replacement),
        },
        Command::Batch {
            commands: vec![
                Command::MoveElement {
                    id: "qr-1".into(),
                    dx_mm: 1.0,
                    dy_mm: 0.0,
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
    assert_eq!(ops.len(), 24, "every command variant covered");
}

#[test]
fn failing_command_leaves_template_unchanged() {
    let original = sample();
    let failing = [
        Command::RemoveElement { id: "nope".into() },
        Command::AddElement {
            kind: ElementKind::Qr(QrProps::default()),
            bounds: Bounds::new(0.0, 0.0, 1.0, 1.0),
            name: None,
            id: Some("text-1".into()),
            index: None,
            parent: None,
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
        Command::ConvertToTape {
            tape: TapeSpec::laminated(13.0, Color::White, Color::Black),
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
        dx_mm: 1.0,
        dy_mm: 0.0,
    })
    .unwrap();
    doc.execute(Command::AddElement {
        kind: ElementKind::Frame(FrameProps::default()),
        bounds: Bounds::new(0.0, 0.0, 2.0, 2.0),
        name: None,
        id: None,
        index: None,
        parent: None,
    })
    .unwrap();
    let two = to_json(&doc.template);
    assert!(doc.is_dirty());
    assert_eq!(doc.revision(), 2);
    assert!(doc.template.element("frame-1").is_some());

    assert!(doc.undo().unwrap());
    assert!(doc.template.element("frame-1").is_none());
    assert!(doc.undo().unwrap());
    assert_eq!(to_json(&doc.template), original);
    assert!(!doc.is_dirty());
    assert!(!doc.can_undo());

    assert!(doc.redo().unwrap());
    assert!(doc.redo().unwrap());
    assert!(!doc.redo().unwrap());
    assert_eq!(to_json(&doc.template), two);
    assert_eq!(doc.template.element("frame-1").unwrap().id, "frame-1");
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
    let text = bound.template.element("text-1").unwrap();
    let ElementKind::Text(text) = &text.kind else {
        panic!("expected text")
    };
    assert_eq!(text.content, "Grace Hopper");
    assert_eq!(bound.values.get("name"), Some(&json!("Grace Hopper")));
    assert!(bound.values.get("extra").is_none());

    // Falls back to the default.
    let bound = bind(&t, &Map::new()).unwrap();
    let ElementKind::Qr(qr) = &bound.template.element("qr-1").unwrap().kind else {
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
    let ElementKind::Text(p) = &bound.template.element("text-1").unwrap().kind else {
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
    t.fields[0].default = None;
    let err = bind(&t, &data(json!({"name": null}))).unwrap_err();
    assert_eq!(
        err.to_string(),
        "[bind error]: Missing value for required field `name`"
    );

    t.fields[0].required = false;
    let bound = bind(&t, &Map::new()).unwrap();
    assert_eq!(bound.values["name"], json!(""));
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
    t.elements[1].bounds.y = 5.0; // qr bottom 13 mm > 9.88 mm
    t.elements[2].bounds.w = 0.0;
    t.elements[0].bounds.w = 60.0; // past fixed content length of 50 mm
    let issues = validate(&t, &p, None);
    let outside: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::OutsidePrintableArea)
        .map(|i| i.element_id.as_deref().unwrap())
        .collect();
    assert_eq!(outside, ["rect-1", "qr-1"]);
    assert!(
        issues
            .iter()
            .any(|i| i.code == IssueCode::InvalidSize && i.element_id.as_deref() == Some("text-1"))
    );
    assert!(has_errors(&issues));

    // Unknown placeholder and bad syntax.
    let mut t = sample();
    if let ElementKind::Text(text) = &mut t.elements[2].kind {
        text.content = "{{ nope }}".into();
    }
    if let ElementKind::Qr(qr) = &mut t.elements[1].kind {
        qr.data = "{{ name ".into();
    }
    let c = codes(&validate(&t, &p, None));
    assert!(c.contains(&IssueCode::UnknownPlaceholder));
    assert!(c.contains(&IssueCode::InvalidPlaceholderSyntax));

    // Required field without default.
    let mut t = sample();
    t.fields[0].default = None;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::RequiredFieldWithoutDefault]);
    assert_eq!(issues[0].severity, Severity::Warning);
    assert!(!has_errors(&issues));

    // Unsupported tape width.
    let mut t = sample();
    t.tape.width_mm = 13.0;
    assert!(codes(&validate(&t, &p, None)).contains(&IssueCode::UnsupportedTapeWidth));

    // Loaded tape mismatch names what to switch to.
    let t = sample();
    let loaded = TapeSpec::laminated(24.0, Color::Yellow, Color::Black);
    let issues = validate(&t, &p, Some(&loaded));
    let mismatches: Vec<_> = issues
        .iter()
        .filter(|i| i.code == IssueCode::TapeMismatch)
        .collect();
    assert_eq!(mismatches.len(), 1);
    assert_eq!(
        mismatches[0].to_string(),
        "[validation error]: Expected tape width 12 mm, loaded 24 mm: \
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
    let loaded = TapeSpec {
        media: MediaKind::NonLaminated,
        ..TapeSpec::laminated(12.0, Color::White, Color::Black)
    };
    let issues = validate(&t, &p, Some(&loaded));
    assert!(!has_errors(&issues));
    assert!(codes(&issues).contains(&IssueCode::TapeAttributeMismatch));
    // HS 11.7 mm prints pins 31..97, 12 mm tape 29..99: a width mismatch.
    let loaded = TapeSpec {
        media: MediaKind::HeatShrink,
        ..TapeSpec::laminated(11.7, Color::White, Color::Black)
    };
    let mut any_media = t.clone();
    any_media.requirements.enforce_media = false;
    let issues = validate(&any_media, &p, Some(&loaded));
    assert!(
        issues.iter().any(|i| i.code == IssueCode::TapeMismatch
            && i.message
                .starts_with("Expected tape width 12 mm, loaded 11.7 mm")),
        "{issues:?}"
    );
    let mut relaxed = t.clone();
    relaxed.requirements.enforce_tape_color = false;
    let loaded = TapeSpec::laminated(12.0, Color::Yellow, Color::Black);
    assert!(validate(&relaxed, &p, Some(&loaded)).is_empty());

    // Half cut on non-laminated media.
    let mut t = sample();
    t.tape.media = MediaKind::NonLaminated;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::HalfCutUnsupported]);
    assert_eq!(issues[0].severity, Severity::Warning);
    t.half_cut = false;
    assert!(validate(&t, &p, None).is_empty());

    // Remaining checks: duplicates, properties, length, margins, device.
    let mut t = sample();
    t.elements[1].id = "rect-1".into();
    t.fields.push(t.fields[0].clone());
    if let ElementKind::Frame(r) = &mut t.elements[0].kind {
        r.stroke_mm = -1.0;
    }
    t.length = LabelLength::Fixed { mm: 2000.0 };
    t.margins.leading_mm = 0.5;
    t.dpi = 360;
    let c = codes(&validate(&t, &p, None));
    for code in [
        IssueCode::DuplicateElementId,
        IssueCode::DuplicateFieldName,
        IssueCode::InvalidProperty,
        IssueCode::LengthOutOfRange,
        IssueCode::MarginBelowMinimum,
        IssueCode::ResolutionMismatch,
    ] {
        assert!(c.contains(&code), "{code}");
    }
}

#[test]
fn convert_12_to_24_mm() {
    let p = pt_p750w();
    let t = sample();
    let mut converted = t.clone();
    let tape = TapeSpec::laminated(24.0, Color::White, Color::Black);
    let inverse = Command::ConvertToTape { tape: tape.clone() }
        .apply(&mut converted)
        .unwrap();

    let s = p.printable_height_mm(24.0).unwrap() / p.printable_height_mm(12.0).unwrap();
    assert!((s - 128.0 / 70.0).abs() < 1e-12);
    assert_eq!(converted.tape, tape);
    assert_eq!(converted.margins, t.margins);

    let qr = converted.element("qr-1").unwrap().bounds;
    assert!((qr.x - 0.5 * s).abs() < 1e-9);
    assert!((qr.h - 9.0 * s).abs() < 1e-9);
    let ElementKind::Text(text) = &converted.element("text-1").unwrap().kind else {
        panic!("expected text")
    };
    assert_eq!(text.size, FontSize::FitFrame { max_pt: 24.0 * s });
    let ElementKind::Frame(rect) = &converted.element("rect-1").unwrap().kind else {
        panic!("expected frame")
    };
    assert!((rect.stroke_mm - 0.3 * s).abs() < 1e-12);
    let LabelLength::Fixed { mm } = converted.length else {
        panic!("expected fixed length")
    };
    assert!((mm - (50.0 * s + 4.0)).abs() < 1e-9);

    // Layout that fit 12 mm fits 24 mm.
    assert!(validate(&converted, &p, Some(&tape)).is_empty());

    inverse.apply(&mut converted).unwrap();
    assert_eq!(converted, t);
}

#[test]
fn set_dpi_checks_and_undoes() {
    let mut t = sample();
    assert_eq!(t.dpi, 180);
    let inverse = Command::SetDpi { dpi: 360 }.apply(&mut t).unwrap();
    assert_eq!(t.dpi, 360);
    assert_eq!(inverse, Command::SetDpi { dpi: 180 });
    let err = Command::SetDpi { dpi: 300 }.apply(&mut t).unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Unsupported resolution 300 dpi, expected 180 or 360"
    );
    assert_eq!(t.dpi, 360);
    inverse.apply(&mut t).unwrap();
    assert_eq!(t, sample());
}

/// The template's resolution picks the reference pin table: 12 mm TZe is
/// 70 pins at 180 dpi and 150 pins at 360 dpi.
#[test]
fn reference_profile_follows_dpi() {
    let mut t = sample();
    let p180 = t.reference_profile().unwrap();
    assert_eq!(p180.id, PT_P750W_ID);
    t.dpi = 360;
    let p360 = t.reference_profile().unwrap();
    assert_eq!(p360.dpi(), 360);
    let h = p360.printable_height_for(&t.tape).unwrap();
    assert!((h - 150.0 * 25.4 / 360.0).abs() < 1e-9);
    // 36 mm only exists at 360 dpi; at 180 dpi validation reports it.
    t.tape.width_mm = 36.0;
    assert!(t.reference_profile().unwrap().supports_tape(&t.tape));
    t.dpi = 180;
    let p = t.reference_profile().unwrap();
    assert!(codes(&validate(&t, &p, None)).contains(&IssueCode::UnsupportedTapeWidth));
    t.dpi = 300;
    assert!(t.reference_profile().is_none());
}

/// A 360 dpi template printed on a 180 dpi printer warns and validates
/// against the printer's pin table: content beyond its printable height
/// is an error.
#[test]
fn printing_at_other_resolution_warns() {
    let mut t = sample();
    t.dpi = 360;
    let p750w = pt_p750w();
    let issues = validate(&t, &p750w, Some(&t.tape));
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
    let qr = t.elements.iter().position(|e| e.id == "qr-1").unwrap();
    t.elements[qr].bounds.y = 0.0;
    t.elements[qr].bounds.h = 10.5;
    let p900 = t.reference_profile().unwrap();
    assert!(!has_errors(&validate(&t, &p900, None)));
    assert!(codes(&validate(&t, &p750w, None)).contains(&IssueCode::OutsidePrintableArea));
}

#[test]
fn convert_uses_template_resolution() {
    let mut t = sample();
    t.dpi = 360;
    let tape = TapeSpec::laminated(24.0, Color::White, Color::Black);
    let converted = convert_to_tape(&t, &tape).unwrap();
    let s = 320.0 / 150.0;
    let qr = converted.element("qr-1").unwrap().bounds;
    assert!((qr.h - 9.0 * s).abs() < 1e-9);
    // 36 mm has no pin table at 180 dpi.
    t.dpi = 180;
    let wide = TapeSpec::laminated(36.0, Color::White, Color::Black);
    assert_eq!(
        convert_to_tape(&t, &wide).unwrap_err().to_string(),
        "[model error]: Unsupported tape width 36 mm at 180 dpi"
    );
}

/// Adapting to a 360 dpi printer with 24 mm tape: the resolution first,
/// then the tape scaled at 360 dpi, one batch that undoes in one step.
#[test]
fn adapt_to_printer_sets_dpi_then_converts() {
    let t = sample();
    assert_eq!((t.dpi, t.tape.width_mm), (180, 12.0));
    let p900w = device_profile("brother-pt-p900w").unwrap();
    let tape = TapeSpec::laminated(24.0, Color::Yellow, Color::Black);
    let cmd = adapt_to_printer(&t, &tape, &p900w, true).unwrap();
    assert_eq!(
        cmd,
        Command::Batch {
            commands: vec![
                Command::SetDpi { dpi: 360 },
                Command::ConvertToTape { tape: tape.clone() },
            ]
        }
    );
    let mut adapted = t.clone();
    let inverse = cmd.apply(&mut adapted).unwrap();
    assert_eq!((adapted.dpi, &adapted.tape), (360, &tape));
    // 12 mm is 150 pins and 24 mm 320 pins at 360 dpi.
    let qr = adapted.element("qr-1").unwrap().bounds;
    let before = t.element("qr-1").unwrap().bounds;
    assert!((qr.h - before.h * 320.0 / 150.0).abs() < 1e-9);
    inverse.apply(&mut adapted).unwrap();
    assert_eq!(adapted, t);

    // Scale layout off: the tape only.
    assert_eq!(
        adapt_to_printer(&t, &tape, &p900w, false).unwrap(),
        Command::Batch {
            commands: vec![
                Command::SetDpi { dpi: 360 },
                Command::SetTape { tape: tape.clone() },
            ]
        }
    );
}

#[test]
fn adapt_to_printer_at_same_dpi_changes_tape_only() {
    let t = sample();
    let p750w = pt_p750w();
    let narrow = TapeSpec::laminated(9.0, Color::Yellow, Color::Black);
    assert_eq!(
        adapt_to_printer(&t, &narrow, &p750w, true).unwrap(),
        Command::Batch {
            commands: vec![Command::ConvertToTape {
                tape: narrow.clone()
            }]
        }
    );
    // Same width, other colour: the printable height stays, no scaling.
    let yellow = TapeSpec::laminated(12.0, Color::Yellow, Color::Black);
    assert_eq!(
        adapt_to_printer(&t, &yellow, &p750w, true).unwrap(),
        Command::Batch {
            commands: vec![Command::SetTape {
                tape: yellow.clone()
            }]
        }
    );
    assert_eq!(
        tape_command(&t, narrow.clone(), 180, false),
        Command::SetTape { tape: narrow }
    );
}

#[test]
fn adapt_to_printer_matching_tape() {
    let t = sample();
    assert_eq!(adapt_to_printer(&t, &t.tape, &pt_p750w(), true), None);
    // Same tape on a 360 dpi printer: the resolution only.
    let p900w = device_profile("brother-pt-p900w").unwrap();
    assert_eq!(
        adapt_to_printer(&t, &t.tape, &p900w, true).unwrap(),
        Command::Batch {
            commands: vec![Command::SetDpi { dpi: 360 }]
        }
    );
}

#[test]
fn schemas_describe_types() {
    let template = serde_json::to_value(template_schema()).unwrap();
    assert!(template["properties"]["elements"].is_object());
    let command = serde_json::to_string(&command_schema()).unwrap();
    for op in ["add_element", "convert_to_tape", "update_element", "batch"] {
        assert!(command.contains(op), "{op}");
    }
}

#[test]
fn catalogue_covers_sample_tape() {
    let p = pt_p750w();
    let t = sample();
    assert!(p.catalogue_for_width(12.0).any(|c| *c == t.tape));
}

#[test]
fn heat_shrink_templates() {
    let p = pt_p750w();
    let tube = TapeSpec {
        width_mm: 17.7,
        media: MediaKind::HeatShrink,
        tape_color: Color::White,
        text_color: Color::Black,
    };
    let mut t = sample();
    t.elements.clear();
    t.tape = tube.clone();
    t.half_cut = true;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::HalfCutUnsupported]);
    assert_eq!(
        issues[0].to_string(),
        "[validation warning]: Cannot half cut heat-shrink 2:1 tube: full cut only, disable half cut"
    );

    t.half_cut = false;
    assert!(validate(&t, &p, None).is_empty());
    t.length = LabelLength::Fixed { mm: 600.0 };
    assert_eq!(
        codes(&validate(&t, &p, None)),
        [IssueCode::LengthOutOfRange]
    );

    // 17.7 mm exists only as a tube.
    let mut flat = t.clone();
    flat.length = LabelLength::Fixed { mm: 30.0 };
    flat.tape.media = MediaKind::Laminated;
    let issues = validate(&flat, &p, None);
    assert_eq!(codes(&issues), [IssueCode::UnsupportedTapeWidth]);
    assert_eq!(
        issues[0].message,
        "Unsupported tape width 17.7 mm for Brother PT-P750W"
    );

    // HS 3:1 9.0 mm and 9 mm tape differ in printable height.
    let hs3 = TapeSpec {
        width_mm: 9.0,
        media: MediaKind::HeatShrink3To1,
        ..tube.clone()
    };
    let flat9 = TapeSpec::laminated(9.0, Color::White, Color::Black);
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
    let ElementKind::Qr(qr) = &t.elements[1].kind else {
        panic!("expected qr")
    };
    assert_eq!(qr.quiet_zone, QR_STANDARD_QUIET_ZONE);
    assert_eq!(qr.module_dots, None);
    let v = to_json(&t);
    assert!(v["elements"][1]["kind"].get("quiet_zone").is_none());

    let mut t = sample();
    let cmd = Command::UpdateElement {
        id: "qr-1".into(),
        properties: props(json!({"quiet_zone": 2, "module_dots": 3})),
    };
    cmd.apply(&mut t).unwrap();
    let v = to_json(&t);
    assert_eq!(v["elements"][1]["kind"]["quiet_zone"], 2);
    assert_eq!(v["elements"][1]["kind"]["module_dots"], 3);
    assert!(validate(&t, &pt_p750w(), None).is_empty());

    let cmd = Command::UpdateElement {
        id: "qr-1".into(),
        properties: props(json!({"quiet_zone": 5, "module_dots": 9})),
    };
    cmd.apply(&mut t).unwrap();
    let issues = validate(&t, &pt_p750w(), None);
    let messages: Vec<String> = issues.iter().map(ToString::to_string).collect();
    assert_eq!(
        messages,
        [
            "[validation error]: Invalid quiet zone 5 in `qr-1`, expected 0 to 4 modules",
            "[validation error]: Invalid module size 9 in `qr-1`, expected 1 to 8 dots",
        ]
    );
    if let ElementKind::Qr(qr) = &mut t.elements[1].kind {
        qr.quiet_zone = 0;
        qr.module_dots = Some(0);
    }
    assert_eq!(
        codes(&validate(&t, &pt_p750w(), None)),
        [IssueCode::InvalidProperty]
    );

    let schema = serde_json::to_string(&template_schema()).unwrap();
    assert!(schema.contains("quiet_zone") && schema.contains("module_dots"));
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
    t.tape = TapeSpec::laminated(9.0, Color::White, Color::Black);
    t.elements.truncate(1);
    let reported = p.reported_height_for(&t.tape).unwrap();
    assert_eq!(reported, 7.05);

    // A bounds ending exactly at the reported height passes.
    t.elements[0].bounds.h = reported;
    assert!(validate(&t, &p, None).is_empty());

    // The nominal 7.1 mm lies past the pins; the message rounds the edge
    // up and the limit down.
    t.elements[0].bounds.h = 7.1;
    let issues = validate(&t, &p, None);
    assert_eq!(codes(&issues), [IssueCode::OutsidePrintableArea]);
    assert_eq!(
        issues[0].message,
        "Outside printable area: `rect-1` bottom edge at 7.10 mm, printable height 7.05 mm"
    );
    t.elements[0].bounds.h = 7.0556;
    let issues = validate(&t, &p, None);
    assert!(
        issues[0]
            .message
            .ends_with("bottom edge at 7.06 mm, printable height 7.05 mm"),
        "{}",
        issues[0].message
    );

    // Past a lower limit the value rounds down.
    t.elements[0].bounds.h = 5.0;
    t.elements[0].bounds.y = -0.001;
    let issues = validate(&t, &p, None);
    assert!(issues[0].message.ends_with("top edge at -0.01 mm"));
}
