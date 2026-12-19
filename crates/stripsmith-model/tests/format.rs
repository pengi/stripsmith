//! JSON shapes of the template format: number-or-object keys, rotation,
//! auto layout, the placement of elements by their parent and the media
//! object.

#![recursion_limit = "256"]

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use stripsmith_model::*;

/// Checks that `json` parses as `value` and serializes back to `json`.
fn round_trip<T>(json: Value, value: T)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let parsed: T = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(parsed, value, "{json}");
    assert_eq!(serde_json::to_value(&value).unwrap(), json);
}

fn parse_err<T: DeserializeOwned + std::fmt::Debug>(json: Value) -> String {
    serde_json::from_value::<T>(json).unwrap_err().to_string()
}

#[test]
fn size_rules() {
    round_trip(json!(12.5), SizeRule::Fixed(12.5));
    round_trip(json!({"mode": "hug"}), SizeRule::hug());
    round_trip(
        json!({"mode": "hug", "min": 2.0, "max": 20.0}),
        SizeRule::Hug(Limits {
            min: Some(2.0),
            max: Some(20.0),
        }),
    );
    round_trip(
        json!({"mode": "fill", "max": 5.0}),
        SizeRule::Fill(Limits {
            min: None,
            max: Some(5.0),
        }),
    );
    // Integers read as millimetres too.
    let fixed: SizeRule = serde_json::from_value(json!(3)).unwrap();
    assert_eq!(fixed, SizeRule::Fixed(3.0));

    round_trip(json!(4.0), FreeRule::Fixed(4.0));
    round_trip(
        json!({"mode": "hug", "min": 1.0}),
        FreeRule::Hug(Limits {
            min: Some(1.0),
            max: None,
        }),
    );
    let err = parse_err::<FreeRule>(json!({"mode": "fill"}));
    assert!(err.contains("fill` outside auto-layout frame"), "{err}");
    let err = parse_err::<SizeRule>(json!({"mode": "fixed", "mm": 3}));
    assert!(err.contains("unknown variant `fixed`"), "{err}");
    assert!(parse_err::<SizeRule>(json!({"mode": "hug", "min_mm": 1})).contains("min_mm"));
    assert!(parse_err::<SizeRule>(json!("12")).contains("a number or an object"));

    round_trip(
        json!({"width": 10.0, "height": {"mode": "hug"}}),
        Size {
            width: SizeRule::Fixed(10.0),
            height: SizeRule::hug(),
        },
    );
}

#[test]
fn font_sizes() {
    round_trip(json!(14.0), FontSize::Fixed(14.0));
    round_trip(
        json!({"mode": "fit_box", "max": 30.0}),
        FontSize::FitBox { max: 30.0 },
    );
    let default: FontSize = serde_json::from_value(json!({"mode": "fit_box"})).unwrap();
    assert_eq!(default, FontSize::FitBox { max: 72.0 });
    assert!(parse_err::<FontSize>(json!({"mode": "points", "pt": 3})).contains("points"));
}

#[test]
fn module_sizes() {
    round_trip(json!(3), ModuleSize::Fixed(3));
    round_trip(json!({"mode": "fit_box"}), ModuleSize::FitBox);
    for bad in [json!(0), json!(9)] {
        let err = parse_err::<ModuleSize>(bad.clone());
        assert!(err.contains("expected 1 to 8 dots"), "{bad}: {err}");
    }
    assert!(parse_err::<ModuleSize>(json!(2.5)).contains("floating point"));

    // Fit box is the default and stays out of the file.
    let qr: QrProps = serde_json::from_value(json!({"data": "x"})).unwrap();
    assert_eq!(qr.module_size, ModuleSize::FitBox);
    assert!(
        serde_json::to_value(&qr)
            .unwrap()
            .get("module_size")
            .is_none()
    );
}

/// Returns the media of 12 mm Brother tape with defaults elsewhere.
fn tape12() -> Value {
    json!({"type": "tape", "size": 12, "printable": {"size": 9.87},
           "system": {"type": "brother_ptouch"}})
}

#[test]
fn tape_media_round_trips() {
    let json = json!({
        "type": "tape",
        "size": 24.0,
        "printable": {"size": 18.06},
        "length": {"mode": "auto", "min": 20.0},
        "margins": {"leading": 2.0, "trailing": 3.0},
        "orientation": "horizontal",
        "resolution": 180,
        "material": {"type": "laminated", "color": "white", "text_color": "black"},
        "system": {"type": "brother_ptouch", "half_cut": false},
        "enforce": {"size": true, "system": true,
                    "material": {"type": false, "color": true, "text_color": true}}
    });
    let mut enforce = Enforce::default();
    enforce.material.r#type = false;
    let media = Media::Tape(TapeMedia {
        size: 24.0,
        printable: TapePrintable { size: 18.06 },
        length: LabelLength::Auto { min: 20.0 },
        margins: TapeMargins {
            leading: 2.0,
            trailing: 3.0,
        },
        common: MediaCommon {
            system: Some(System::BrotherPtouch { half_cut: false }),
            enforce,
            ..MediaCommon::default()
        },
    });
    round_trip(json, media);
}

#[test]
fn label_media_round_trips() {
    let json = json!({
        "type": "label",
        "width": 102.0, "height": 152.0,
        "margins": {"left": 2.0, "right": 2.0, "top": 2.0, "bottom": 2.0},
        "corner_radius": 3.0,
        "orientation": "vertical",
        "resolution": 203,
        "material": {"type": "paper", "color": "white", "text_color": "black"},
        "enforce": {"size": true, "system": true,
                    "material": {"type": true, "color": true, "text_color": true}}
    });
    let media = Media::Label(LabelMedia {
        width: 102.0,
        height: 152.0,
        margins: Padding::uniform(2.0),
        corner_radius: 3.0,
        common: MediaCommon {
            orientation: Orientation::Vertical,
            resolution: 203,
            material: Material {
                r#type: MaterialType::Paper,
                color: Color::White,
                text_color: Color::Black,
            },
            system: None,
            enforce: Enforce::default(),
        },
    });
    round_trip(json, media.clone());
    assert_eq!(media.canvas(Axis::X), Some(98.0));
    assert_eq!(media.canvas(Axis::Y), Some(148.0));
    assert_eq!(media.feed_axis(), Axis::Y);
    assert_eq!(media.fixed_length(), Some(152.0));
    assert_eq!(media.printable_across(), 98.0);
}

#[test]
fn media_defaults() {
    let m: Media = serde_json::from_value(json!(
        {"type": "tape", "size": 12, "printable": {"size": 9.87}}
    ))
    .unwrap();
    let Media::Tape(t) = &m else { panic!("{m:?}") };
    assert_eq!(t.length, LabelLength::Auto { min: 0.0 });
    assert_eq!(t.margins, TapeMargins::default());
    assert_eq!(t.common, MediaCommon::default());
    assert_eq!(m.orientation(), Orientation::Horizontal);
    assert_eq!(m.resolution(), DEFAULT_RESOLUTION);
    assert_eq!(m.material(), &Material::default());
    assert_eq!(m.material().r#type, MaterialType::Laminated);
    assert_eq!(m.enforce(), &Enforce::default());
    // Absent system: generic tape, serialized without the key.
    assert_eq!(m.system(), None);
    assert!(!t.half_cut());
    assert!(serde_json::to_value(&m).unwrap().get("system").is_none());
    let sys: System = serde_json::from_value(json!({"type": "brother_ptouch"})).unwrap();
    assert_eq!(sys, System::BrotherPtouch { half_cut: true });

    let l: Media =
        serde_json::from_value(json!({"type": "label", "width": 50, "height": 30})).unwrap();
    let Media::Label(l) = l else { panic!() };
    assert_eq!((l.margins, l.corner_radius), (Padding::default(), 0.0));
    assert_eq!(l.common, MediaCommon::default());

    let e: Enforce = serde_json::from_value(json!({"material": {"color": false}})).unwrap();
    assert!(e.size && e.system && e.material.r#type && !e.material.color);
}

#[test]
fn media_keys_belong_to_their_type() {
    let err = parse_err::<Media>(json!({"type": "label", "width": 50, "height": 30, "size": 12}));
    assert!(err.contains("unknown field `size`"), "{err}");
    let err = parse_err::<Media>(
        json!({"type": "tape", "size": 12, "printable": {"size": 9.87}, "width": 50}),
    );
    assert!(err.contains("unknown field `width`"), "{err}");
    let err = parse_err::<Media>(json!({"type": "tape", "size": 12}));
    assert!(err.contains("missing field `printable`"), "{err}");
    let err = parse_err::<Media>(json!({"type": "label", "width": 50}));
    assert!(err.contains("missing field `height`"), "{err}");
    let err = parse_err::<Media>(json!({"type": "roll", "size": 12}));
    assert!(err.contains("unknown variant `roll`"), "{err}");
    let err = parse_err::<Media>(
        json!({"type": "tape", "size": 12, "printable": {"size": 9.87},
                                        "margins": {"left": 1, "right": 1}}),
    );
    assert!(err.contains("unknown field `left`"), "{err}");
    let err = parse_err::<Media>(
        json!({"type": "tape", "size": 12, "printable": {"size": 9.87},
                                        "system": {"type": "brother_ptouch", "cut": true}}),
    );
    assert!(err.contains("unknown field `cut`"), "{err}");
}

#[test]
fn unsupported_media_errors() {
    let label: Media =
        serde_json::from_value(json!({"type": "label", "width": 50, "height": 30})).unwrap();
    assert_eq!(
        label.brother_tape().unwrap_err().to_string(),
        "[media error]: Unsupported media `label`, expected `tape`"
    );
    let mut vertical: Media = serde_json::from_value(tape12()).unwrap();
    assert!(vertical.brother_tape().is_ok());
    vertical.common_mut().unwrap().orientation = Orientation::Vertical;
    assert_eq!(
        vertical.brother_tape().unwrap_err().to_string(),
        "[media error]: Unsupported orientation `vertical`, expected `horizontal`"
    );
    let generic: Media =
        serde_json::from_value(json!({"type": "tape", "size": 12, "printable": {"size": 9.87}}))
            .unwrap();
    assert_eq!(
        generic.brother_tape().unwrap_err().to_string(),
        "[media error]: Missing media system, expected `brother_ptouch`"
    );
}

#[test]
fn vertical_tape_canvas() {
    let mut m: Media = serde_json::from_value(json!({
        "type": "tape", "size": 12, "printable": {"size": 9.87}, "length": 50,
        "orientation": "vertical"
    }))
    .unwrap();
    assert_eq!(m.feed_axis(), Axis::Y);
    assert_eq!(m.canvas(Axis::X), Some(9.87));
    assert_eq!(m.canvas(Axis::Y), Some(46.0));
    m.common_mut().unwrap().orientation = Orientation::Horizontal;
    assert_eq!(m.canvas(Axis::X), Some(46.0));
    assert_eq!(m.canvas(Axis::Y), Some(9.87));
    m.as_tape_mut().unwrap().length = LabelLength::Auto { min: 0.0 };
    assert_eq!(m.canvas(Axis::X), None);
}

#[test]
fn label_lengths() {
    round_trip(json!(54.0), LabelLength::Fixed(54.0));
    round_trip(
        json!({"mode": "auto", "min": 20.0}),
        LabelLength::Auto { min: 20.0 },
    );
    let auto: LabelLength = serde_json::from_value(json!({"mode": "auto"})).unwrap();
    assert_eq!(auto, LabelLength::default());
}

#[test]
fn rotation_is_degrees_in_the_kind() {
    let kind: ElementKind =
        serde_json::from_value(json!({"type": "text", "content": "A", "rotation": 270})).unwrap();
    assert_eq!(kind.rotation(), Rotation::R270);
    assert_eq!(serde_json::to_value(&kind).unwrap()["rotation"], 270);
    // Upright content omits the key.
    let upright = ElementKind::Image(ImageProps::default());
    assert!(
        serde_json::to_value(&upright)
            .unwrap()
            .get("rotation")
            .is_none()
    );
    let err = parse_err::<ElementKind>(json!({"type": "qr", "rotation": 45}));
    assert!(
        err.contains("invalid rotation 45, expected 0, 90, 180 or 270"),
        "{err}"
    );
    // Frames and lines have no rotation.
    for ty in ["frame", "line"] {
        let err = parse_err::<ElementKind>(json!({"type": ty, "rotation": 90}));
        assert!(err.contains("unknown field `rotation`"), "{ty}: {err}");
        let kind: ElementKind = serde_json::from_value(json!({ "type": ty })).unwrap();
        assert_eq!(kind.rotation(), Rotation::R0);
    }
}

#[test]
fn auto_layout_forms() {
    round_trip(
        json!({"direction": "horizontal", "gap": 1.4, "justify": "start", "align": "baseline"}),
        AutoLayout::row(1.4, Justify::Start, RowAlign::Baseline),
    );
    let layout: AutoLayout = serde_json::from_value(json!({
        "direction": "vertical",
        "padding": {"top": 1.0},
        "justify": "space_between",
        "align": "center"
    }))
    .unwrap();
    assert_eq!(layout.direction(), LayoutDirection::Vertical);
    assert_eq!(layout.padding().top, 1.0);
    assert_eq!(layout.justify(), Justify::SpaceBetween);
    assert_eq!(layout.align(), CrossAlign::Center);
    assert_eq!(layout.gap(), 0.0);

    // Baseline is an alignment of rows only.
    let err = parse_err::<AutoLayout>(json!({"direction": "vertical", "align": "baseline"}));
    assert!(err.contains("unknown variant `baseline`"), "{err}");
    assert!(parse_err::<AutoLayout>(json!({"gap": 1})).contains("direction"));
    assert!(
        parse_err::<AutoLayout>(json!({"direction": "horizontal", "gap_mm": 1})).contains("gap_mm")
    );
}

#[test]
fn placement_follows_the_parent() {
    let frame = |layout: Option<Value>, child: Value| {
        let mut kind = json!({"type": "frame", "children": [child]});
        if let Some(l) = layout {
            kind["layout"] = l;
        }
        json!({
            "id": "frame-1",
            "position": {"x": 0, "y": 0},
            "size": {"width": {"mode": "hug"}, "height": 10},
            "kind": kind
        })
    };
    let row = json!({"direction": "horizontal"});
    let text = |extra: Value| {
        let mut e = json!({
            "id": "text-1",
            "size": {"width": {"mode": "fill"}, "height": 4},
            "kind": {"type": "text", "content": "A", "size": 10}
        });
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    };

    // An auto-layout frame places its children: no position, fill allowed.
    let e: FreeChild = serde_json::from_value(frame(Some(row.clone()), text(json!({})))).unwrap();
    let children = e.node.children();
    assert!(children.is_auto());
    assert_eq!(children.get(0).unwrap().position(), None);
    assert_eq!(
        children.get(0).unwrap().size_rule(Axis::X),
        SizeRule::fill()
    );

    // A position under an auto-layout frame does not parse.
    let err = serde_json::from_value::<FreeChild>(frame(
        Some(row),
        text(json!({"position": {"x": 1, "y": 1}})),
    ))
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("invalid position of `text-1` in auto-layout frame"),
        "{err}"
    );

    // Fill under a free parent does not parse.
    let err = serde_json::from_value::<FreeChild>(frame(
        None,
        text(json!({"position": {"x": 1, "y": 1}})),
    ))
    .unwrap_err()
    .to_string();
    assert!(err.contains("fill` outside auto-layout frame"), "{err}");
    let err = serde_json::from_value::<Template>(json!({
        "name": "t",
        "media": tape12(),
        "elements": [text(json!({"position": {"x": 1, "y": 1}}))]
    }))
    .unwrap_err()
    .to_string();
    assert!(err.contains("fill` outside auto-layout frame"), "{err}");

    // A free parent needs positions.
    let mut fixed = text(json!({}));
    fixed["size"]["width"] = json!(5);
    let err = serde_json::from_value::<FreeChild>(frame(None, fixed.clone()))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing position of `text-1` in frame without layout"),
        "{err}"
    );
    let err = serde_json::from_value::<Template>(json!({
        "name": "t", "media": tape12(), "elements": [fixed]
    }))
    .unwrap_err()
    .to_string();
    assert!(err.contains("missing field `position`"), "{err}");

    // A detached element takes its placement from `position`.
    let e: Element = serde_json::from_value(text(json!({}))).unwrap();
    assert!(matches!(e, Element::Auto(_)));
    let mut positioned = text(json!({"position": {"x": 1, "y": 2}}));
    positioned["size"]["width"] = json!(5);
    let e: Element = serde_json::from_value(positioned.clone()).unwrap();
    assert_eq!(e.as_ref().position(), Some(Point::new(1.0, 2.0)));
    let back: Element = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
    assert_eq!(back, e);
}

#[test]
fn old_shapes_do_not_parse() {
    let old = json!({
        "name": "old", "dpi": 180, "tape": {"width_mm": 12},
        "elements": [{"id": "rect-1", "bounds": {"x": 0, "y": 0, "w": 5, "h": 5},
                      "kind": {"type": "rect"}}]
    });
    let err = serde_json::from_value::<Template>(old)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown field `dpi`"), "{err}");
    let err = serde_json::from_value::<Template>(json!({"name": "t", "tape": {"width": 12}}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown field `tape`"), "{err}");
    let err = parse_err::<ElementKind>(json!({"type": "rect"}));
    assert!(err.contains("unknown variant `rect`"), "{err}");
    let err = parse_err::<Field>(json!({"name": "a", "required": true}));
    assert!(err.contains("unknown field `required`"), "{err}");
    let err = parse_err::<Field>(json!({"name": "a", "label": "A"}));
    assert!(err.contains("unknown field `label`"), "{err}");
}

#[test]
fn field_when_missing() {
    let f: Field = serde_json::from_value(json!({"name": "a"})).unwrap();
    assert_eq!(f.when_missing, WhenMissing::Empty);
    assert_eq!(f.default_value(), None);
    let f: Field =
        serde_json::from_value(json!({"name": "a", "when_missing": {"default": "x"}})).unwrap();
    assert_eq!(f.default_value(), Some("x"));
    assert_eq!(
        serde_json::to_value(&f).unwrap(),
        json!({"name": "a", "description": "", "when_missing": {"default": "x"}})
    );
}

#[test]
fn field_update_refuses_unknown_keys() {
    let mut t: Template = serde_json::from_value(json!({
        "name": "t",
        "media": {"type": "label", "width": 50, "height": 30},
        "fields": [{"name": "room"}]
    }))
    .unwrap();
    let before = t.clone();
    let cmd: Command = serde_json::from_value(
        json!({"op": "update_field", "name": "room", "properties": {"label": "Room"}}),
    )
    .unwrap();
    let err = cmd.apply(&mut t).unwrap_err().to_string();
    assert!(err.contains("unknown field `label`"), "{err}");
    assert_eq!(t, before);
}

#[test]
fn spec_example_parses() {
    let t: Template = serde_json::from_value(json!({
      "name": "Room label",
      "media": {
        "type": "tape", "size": 24, "printable": {"size": 18.06},
        "length": {"mode": "auto", "min": 20},
        "system": {"type": "brother_ptouch"}
      },
      "fields": [{"name": "room"}, {"name": "rack"}, {"name": "shelf"}],
      "elements": [{
        "id": "group-1", "name": "Centre",
        "position": {"x": 0, "y": 0},
        "size": {"width": {"mode": "hug"}, "height": 18.06},
        "kind": {
          "type": "frame",
          "layout": {"direction": "horizontal", "justify": "center", "align": "center"},
          "children": [{
            "id": "group-2", "name": "Lines",
            "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
            "kind": {
              "type": "frame",
              "layout": {"direction": "vertical", "gap": 0.4},
              "children": [
                {"id": "text-1", "name": "Room",
                 "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                 "kind": {"type": "text", "content": "{{ room }}",
                          "font": {"family": "sans-serif", "weight": 700}, "size": 20}},
                {"id": "group-3", "name": "Location",
                 "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                 "kind": {"type": "frame",
                          "layout": {"direction": "horizontal", "gap": 1.4, "align": "baseline"},
                          "children": [
                            {"id": "text-2", "name": "Rack",
                             "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                             "kind": {"type": "text", "content": "{{ rack }}",
                                      "font": {"family": "sans-serif", "italic": true}, "size": 14}},
                            {"id": "text-3", "name": "Shelf",
                             "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                             "kind": {"type": "text", "content": "{{ shelf }}", "size": 14}}
                          ]}}
              ]
            }
          }]
        }
      }]
    }))
    .unwrap();
    let walked: Vec<(&str, usize, Option<Point>)> = t
        .walk()
        .map(|n| (n.element.id(), n.depth, n.absolute))
        .collect();
    assert_eq!(
        walked,
        [
            ("group-1", 0, Some(Point::new(0.0, 0.0))),
            ("group-2", 1, None),
            ("text-1", 2, None),
            ("group-3", 2, None),
            ("text-2", 3, None),
            ("text-3", 3, None),
        ]
    );
    assert_eq!(t.field("room").unwrap().when_missing, WhenMissing::Empty);
    assert_eq!(t.label_length(), None);
    let issues = validate(&t, &t.reference_profile().unwrap(), None);
    assert!(issues.is_empty(), "{issues:#?}");
}
