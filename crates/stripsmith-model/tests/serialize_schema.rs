//! A serialized template validates against the schema generated for the
//! serialize contract, the one MCP output schemas use. Fields the
//! hand-written serializers omit must not be `required` there.

use schemars::generate::SchemaSettings;
use serde_json::{Value, json};
use stripsmith_model::Template;

fn template(elements: Value) -> Template {
    serde_json::from_value(json!({
        "name": "Schema",
        "media": {"type": "tape", "size": 12.0, "printable": {"size": 9.0}},
        "elements": elements
    }))
    .unwrap()
}

#[test]
fn sparse_and_full_elements_validate_against_the_serialize_schema() {
    let generator = SchemaSettings::draft2020_12()
        .for_serialize()
        .into_generator();
    let schema = serde_json::to_value(generator.into_root_schema_for::<Template>()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let font = json!({"family": "DejaVu Sans"});
    let sparse = template(json!([
        {"id": "frame-1", "position": {"x": 0, "y": 0}, "size": {"width": 5, "height": 5},
         "kind": {"type": "frame"}},
        {"id": "frame-2", "position": {"x": 6, "y": 0},
         "size": {"width": {"mode": "hug"}, "height": 8},
         "kind": {"type": "frame", "layout": {"direction": "horizontal"}, "children": [
            {"id": "text-1", "size": {"width": {"mode": "fill"}, "height": 4},
             "kind": {"type": "text", "content": "x", "font": font, "size": 8}}
         ]}}
    ]));
    let full = template(json!([
        {"id": "frame-1", "name": "Box", "position": {"x": 0, "y": 0},
         "size": {"width": 20, "height": 8},
         "kind": {"type": "frame", "stroke": {"width": 0.3}, "fill": true, "corner_radius": 1,
                  "layout": {"direction": "vertical", "gap": 1}, "children": [
            {"id": "qr-1", "name": "Code", "size": {"width": 5, "height": 5},
             "kind": {"type": "qr", "data": "x"}}
         ]}}
    ]));
    for t in [sparse, full] {
        let json = serde_json::to_value(&t).unwrap();
        let errors: Vec<String> = validator
            .iter_errors(&json)
            .map(|e| format!("{e} at {}", e.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{}\n{json:#}", errors.join("\n"));
    }
}
