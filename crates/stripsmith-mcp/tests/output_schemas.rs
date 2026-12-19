//! Structured results of every tool with an output schema validate against
//! the schema `tools/list` announces. Clients that check the schema reject
//! a result that omits a field the schema requires, so each case compares
//! what the server writes with what it declares.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use common::{Harness, text};
use rmcp::ServiceExt;
use serde_json::{Value, json};
use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_mcp::{ServerOptions, server};

/// Tools with an output schema that no test case can call, with the cause.
/// A tool absent from the cases and from this list fails the test.
const EXEMPT: &[(&str, &str)] = &[
    (
        "use_printer_paper",
        "needs a page printer; `paper_from_page_printer` in page.rs validates it",
    ),
    (
        "list_label_sheet_presets",
        "needs the presets file; `presets_validate_against_output_schemas` in presets.rs validates it",
    ),
    (
        "save_label_sheet_preset",
        "needs the presets file; `presets_validate_against_output_schemas` in presets.rs validates it",
    ),
    (
        "delete_label_sheet_preset",
        "needs the presets file; `presets_validate_against_output_schemas` in presets.rs validates it",
    ),
    (
        "use_label_sheet_preset",
        "needs the presets file; `presets_validate_against_output_schemas` in presets.rs validates it",
    ),
];

/// Starts a server that lists every tool: `show_in_editor` needs an editor
/// window, the printer tools need printing allowed. No case contacts a
/// printer.
async fn start_with_editor() -> Harness {
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let doc = ws.new_document(12.0, 180, "editor").unwrap();
    ws.set_editor(Some(doc)).unwrap();
    let options = ServerOptions {
        host_editor: true,
        allow_print: true,
        ..ServerOptions::default()
    };
    let handler = server(Arc::new(Mutex::new(ws)), options);
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = handler.serve(server_io).await.unwrap();
        running.waiting().await.unwrap();
    });
    Harness {
        client: ().serve(client_io).await.unwrap(),
    }
}

fn font() -> Value {
    json!({"family": "DejaVu Sans"})
}

/// Template with elements without `name`, a frame without `stroke`,
/// `layout` or `children`, and nested auto-layout frames with defaults.
fn sparse_template() -> Value {
    json!({
        "name": "Sparse",
        "fields": [{"name": "x"}],
        "media": {"type": "tape", "size": 12.0, "printable": {"size": 9.0}},
        "elements": [
            {"id": "text-1", "position": {"x": 0, "y": 0}, "size": {"width": 20, "height": 8},
             "kind": {"type": "text", "content": "Hi", "font": font(), "size": 10}},
            {"id": "frame-1", "position": {"x": 22, "y": 0}, "size": {"width": 6, "height": 6},
             "kind": {"type": "frame"}},
            {"id": "frame-2", "position": {"x": 30, "y": 0}, "size": {"width": 40, "height": 8},
             "kind": {"type": "frame", "layout": {"direction": "horizontal"}, "children": [
                {"id": "frame-3", "size": {"width": 12, "height": 8},
                 "kind": {"type": "frame", "layout": {"direction": "vertical"}, "children": [
                    {"id": "text-2", "size": {"width": 10, "height": 4},
                     "kind": {"type": "text", "content": "{{ x }}", "font": font(), "size": 8}}
                 ]}},
                {"id": "frame-4", "size": {"width": 8, "height": 8},
                 "kind": {"type": "frame", "layout": {"direction": "horizontal"}}}
             ]}}
        ]
    })
}

/// Template with every kind, names, strokes, corner radius, layouts and
/// children, on `media`.
fn full_template(media: Value) -> Value {
    json!({
        "name": "Full",
        "media": media,
        "fields": [{"name": "x", "when_missing": {"default": "Hi"}}],
        "elements": [
            {"id": "text-1", "name": "Title", "position": {"x": 0, "y": 0},
             "size": {"width": 30, "height": 8},
             "kind": {"type": "text", "content": "{{ x }}", "font": font(),
                      "size": {"mode": "fit_box", "max": 24}, "rotation": 90,
                      "align": {"horizontal": "center", "vertical": "center"}}},
            {"id": "barcode-1", "name": "Code", "position": {"x": 32, "y": 0},
             "size": {"width": 30, "height": 8},
             "kind": {"type": "barcode", "data": "STRIP-1", "symbology": "code128"}},
            {"id": "qr-1", "name": "QR", "position": {"x": 64, "y": 0},
             "size": {"width": 8, "height": 8},
             "kind": {"type": "qr", "data": "https://example.com", "error_correction": "high"}},
            {"id": "image-1", "name": "Logo", "position": {"x": 146, "y": 0},
             "size": {"width": 8, "height": 8},
             "kind": {"type": "image", "asset": "assets/logo.svg", "fit": "cover",
                      "dither": "floyd_steinberg"}},
            {"id": "line-1", "name": "Rule", "position": {"x": 74, "y": 0},
             "size": {"width": 6, "height": 8},
             "kind": {"type": "line", "direction": "diagonal_up", "stroke": {"width": 0.4}}},
            {"id": "frame-1", "name": "Box", "position": {"x": 82, "y": 0},
             "size": {"width": 40, "height": 8},
             "kind": {"type": "frame", "stroke": {"width": 0.3}, "fill": true,
                      "corner_radius": 1.5,
                      "layout": {"direction": "horizontal", "gap": 1, "justify": "center",
                                 "align": "center",
                                 "padding": {"left": 1, "right": 1, "top": 1, "bottom": 1}},
                      "children": [
                {"id": "text-2", "name": "Inner", "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                 "kind": {"type": "text", "content": "in", "font": font(), "size": 6}},
                {"id": "frame-2", "name": "Column", "size": {"width": 10, "height": {"mode": "fill"}},
                 "kind": {"type": "frame", "stroke": {"width": 0.2}, "corner_radius": 1,
                          "layout": {"direction": "vertical", "gap": 0.5, "align": "end"},
                          "children": [
                    {"id": "qr-2", "name": "Nested", "size": {"width": 5, "height": 5},
                     "kind": {"type": "qr", "data": "n"}}
                 ]}}
             ]}},
            {"id": "frame-3", "name": "Free", "position": {"x": 124, "y": 0},
             "size": {"width": {"mode": "hug"}, "height": {"mode": "hug", "min": 4}},
             "kind": {"type": "frame", "stroke": {"width": 0.3}, "children": [
                {"id": "line-2", "position": {"x": 0, "y": 0}, "size": {"width": 4, "height": 4},
                 "kind": {"type": "line", "direction": "horizontal", "stroke": {"width": 0.3}}}
             ]}}
        ]
    })
}

fn media_variants() -> Vec<(&'static str, Value)> {
    vec![
        (
            "tape",
            json!({"type": "tape", "size": 12.0, "printable": {"size": 9.0},
                        "length": {"mode": "auto", "min": 20.0},
                        "system": {"type": "brother_ptouch"}}),
        ),
        (
            "label",
            json!({"type": "label", "width": 60.0, "height": 30.0,
                         "margins": {"left": 1, "right": 1, "top": 1, "bottom": 1},
                         "corner_radius": 2.0}),
        ),
        (
            "page",
            json!({"type": "page", "width": 210.0, "height": 297.0}),
        ),
        (
            "label_sheet",
            json!({"type": "label_sheet", "width": 210.0, "height": 297.0,
                               "columns": 3, "rows": 8, "gap": {"x": 2, "y": 2},
                               "sheet_margins": {"left": 5, "right": 5, "top": 5, "bottom": 5}}),
        ),
    ]
}

/// Opens `template` from a bare `.json` file and returns its document id.
async fn open(h: &Harness, dir: &std::path::Path, name: &str, template: &Value) -> String {
    let path = dir.join(format!("{name}.json"));
    std::fs::write(&path, serde_json::to_vec_pretty(template).unwrap()).unwrap();
    let opened = h.ok("open_template", json!({"path": path})).await;
    opened["doc"].as_str().unwrap().to_owned()
}

/// Calls to run per tool name: the arguments are built from a document id.
type CallArgs = Box<dyn Fn(&str) -> Vec<Value>>;
type Calls = BTreeMap<&'static str, CallArgs>;

fn calls(dir: &std::path::Path) -> Calls {
    let mut c: Calls = BTreeMap::new();
    let doc = |f: fn(&str) -> Value| -> CallArgs { Box::new(move |d| vec![f(d)]) };
    c.insert("get_template", doc(|d| json!({"doc": d})));
    // A cassette of another size and rows with and without values produce
    // issues, missing fields and render errors.
    c.insert(
        "validate",
        Box::new(|d| {
            vec![
                json!({"doc": d}),
                json!({"doc": d, "data": [{"x": "a"}, {}],
                       "tape": {"size": 24.0,
                                "material": {"type": "laminated", "color": "white",
                                             "text_color": "black"}}}),
            ]
        }),
    );
    c.insert(
        "measure_labels",
        Box::new(|d| {
            vec![
                json!({"doc": d}),
                json!({"doc": d, "rows": [{"x": "a"}, {}]}),
            ]
        }),
    );
    c.insert("get_data_rows", doc(|d| json!({"doc": d})));
    c.insert(
        "set_data_rows",
        doc(|d| json!({"doc": d, "rows": [{"x": "a"}, {"x": "b"}], "mode": "replace"})),
    );
    c.insert("show_data_row", doc(|d| json!({"doc": d, "row": 1})));
    c.insert(
        "apply_commands",
        doc(|d| {
            json!({"doc": d, "label": "add rect", "commands": [
                {"op": "add_element", "kind": {"type": "frame", "stroke": {"width": 0.3}},
                 "position": {"x": 0, "y": 0}, "size": {"width": 5, "height": 5}}
            ]})
        }),
    );
    c.insert("list_documents", doc(|_| json!({})));
    c.insert("list_fonts", doc(|_| json!({})));
    c.insert("list_page_sizes", doc(|_| json!({})));
    c.insert("list_tape_products", doc(|_| json!({})));
    c.insert(
        "new_template",
        Box::new(|_| {
            vec![
                json!({"size": 12}),
                json!({"size": 24, "resolution": 180}),
                json!({"page_size": "A4"}),
                json!({"page_size": "Letter", "landscape": true}),
                json!({"label_sheet": {"page_size": "A4", "columns": 2}}),
            ]
        }),
    );
    let dir = dir.to_owned();
    c.insert(
        "open_template",
        Box::new(move |_| vec![json!({"path": dir.join("sparse.json")})]),
    );
    c.insert("show_in_editor", doc(|d| json!({"doc": d})));
    c
}

#[tokio::test]
async fn structured_results_match_the_listed_output_schemas() {
    let h = start_with_editor().await;
    let tools = h.client.peer().list_all_tools().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut docs = vec![("sparse".to_owned(), sparse_template())];
    docs.extend(
        media_variants()
            .into_iter()
            .map(|(n, m)| (format!("full_{n}"), full_template(m))),
    );
    let mut ids = Vec::new();
    for (name, template) in &docs {
        ids.push((name.clone(), open(&h, dir.path(), name, template).await));
    }
    let cases = calls(dir.path());

    let mut checked = 0;
    for tool in tools.iter().filter(|t| t.output_schema.is_some()) {
        let name: &str = &tool.name;
        if EXEMPT.iter().any(|(n, _)| *n == name) {
            continue;
        }
        let Some(args) = cases.get(name) else {
            panic!(
                "[schema test error]: Tool `{name}` has an output schema, no call and no exemption"
            );
        };
        let schema = Value::Object(tool.output_schema.as_deref().unwrap().clone());
        let validator = jsonschema::validator_for(&schema)
            .unwrap_or_else(|e| panic!("{name}: invalid output schema: {e}"));
        // `show_in_editor` closes the previous editor document, so it runs
        // on documents of its own.
        let own: Vec<(String, String)>;
        let targets = if name == "show_in_editor" {
            let mut fresh = Vec::new();
            for n in 0..2 {
                let created = h.ok("new_template", json!({"size": 12})).await;
                fresh.push((
                    format!("new-{n}"),
                    created["doc"].as_str().unwrap().to_owned(),
                ));
            }
            own = fresh;
            &own
        } else {
            &ids
        };
        for (doc_name, id) in targets {
            for args in args(id) {
                let r = h.call(name, args.clone()).await;
                assert_ne!(r.is_error, Some(true), "{name} on {doc_name}: {}", text(&r));
                let result = r
                    .structured_content
                    .clone()
                    .unwrap_or_else(|| panic!("{name} on {doc_name}: no structured content"));
                let errors: Vec<String> = validator
                    .iter_errors(&result)
                    .map(|e| format!("{} at {}", e, e.instance_path()))
                    .collect();
                assert!(
                    errors.is_empty(),
                    "{name} on {doc_name} with {args}: {}\n{result:#}",
                    errors.join("\n")
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
}

/// Every tool named in the exemptions or the cases exists with an output
/// schema, so a renamed or removed tool does not leave a stale entry.
#[tokio::test]
async fn cases_and_exemptions_name_tools_with_output_schemas() {
    let h = start_with_editor().await;
    let tools = h.client.peer().list_all_tools().await.unwrap();
    let with_schema: Vec<&str> = tools
        .iter()
        .filter(|t| t.output_schema.is_some())
        .map(|t| t.name.as_ref())
        .collect();
    let dir = tempfile::tempdir().unwrap();
    for name in calls(dir.path())
        .keys()
        .chain(EXEMPT.iter().map(|(n, _)| n))
    {
        assert!(with_schema.contains(name), "`{name}` has no output schema");
    }
}
