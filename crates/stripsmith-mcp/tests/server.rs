mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{start, text, text_and_rect};
use serde_json::{Value, json};
use stripsmith_mcp::ServerOptions;

const PRINT_TOOLS: [&str; 7] = [
    "finish_session",
    "print_auto",
    "print_labels",
    "printer_status",
    "set_loaded_tape",
    "start_session",
    "use_loaded_tape",
];

#[tokio::test]
async fn print_tools_need_allow_print() {
    let without = start(ServerOptions::default()).await.tool_names().await;
    assert!(without.contains(&"apply_commands".to_owned()));
    assert!(
        PRINT_TOOLS
            .iter()
            .all(|t| !without.contains(&(*t).to_owned()))
    );

    let h = start(ServerOptions {
        allow_print: true,
        ..ServerOptions::default()
    })
    .await;
    let with = h.tool_names().await;
    assert!(PRINT_TOOLS.iter().all(|t| with.contains(&(*t).to_owned())));

    let tools = h.client.peer().list_all_tools().await.unwrap();
    let print = tools.iter().find(|t| t.name == "print_labels").unwrap();
    let ann = print.annotations.as_ref().unwrap();
    assert_eq!(ann.destructive_hint, Some(true));
    assert_eq!(ann.open_world_hint, Some(true));
    let apply = tools.iter().find(|t| t.name == "apply_commands").unwrap();
    assert!(apply.description.as_deref().unwrap().contains("set_bounds"));
}

#[tokio::test]
async fn design_preview_save_open_roundtrip() {
    let h = start(ServerOptions::default()).await;
    let dir = tempfile::tempdir().unwrap();

    let doc = h
        .ok("new_template", json!({"tape_width_mm": 12.0, "name": "t"}))
        .await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    let applied = h
        .ok(
            "apply_commands",
            json!({"doc": doc, "commands": text_and_rect()}),
        )
        .await;
    assert_eq!(applied["new_element_ids"], json!(["text-1", "frame-1"]));
    assert_eq!(applied["revision"], 1);

    // The documented command examples must stay valid.
    let doc_text = h
        .client
        .peer()
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.name == "apply_commands")
        .unwrap()
        .description
        .unwrap()
        .to_string();
    assert!(doc_text.contains("update_element"));
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [
            {"op":"set_bounds","id":"text-1","bounds":{"x":2,"y":1,"w":40,"h":6,"rotation":"r0"}},
            {"op":"update_element","id":"text-1","properties":{"content":"New","align_h":"center"}}
        ]}),
    )
    .await;

    let r = h
        .call(
            "render_preview",
            json!({"doc": doc, "data": {"x": "Hello"}, "scale": 2}),
        )
        .await;
    assert_ne!(r.is_error, Some(true));
    let img = r.content.iter().find_map(|c| c.as_image()).expect("image");
    assert_eq!(img.mime_type, "image/png");
    let png = STANDARD.decode(&img.data).unwrap();
    let decoded = image::load_from_memory(&png).unwrap();
    assert!(decoded.width() > 0 && decoded.height() > 0);
    let info: Value = serde_json::from_str(&text(&r)).unwrap();
    assert!(info["length_mm"].as_f64().unwrap() > 0.0);
    assert_eq!(info["width_px"], decoded.width());
    assert!(r.structured_content.is_none());
    assert_eq!(info["layout"]["dpi"], 180);
    assert!(info["layout"]["printable_height_mm"].as_f64().unwrap() > 0.0);
    let text_facts = &info["elements"][0];
    assert_eq!(text_facts["element_id"], "text-1");
    assert_eq!(text_facts["type"], "text");
    assert!(text_facts["size_pt"].as_f64().unwrap() > 0.0);

    let path = dir.path().join("t.strip");
    let saved = h
        .ok("save_template", json!({"doc": doc, "path": path}))
        .await;
    assert_eq!(saved["path"], path.display().to_string());

    let opened = h.ok("open_template", json!({"path": path})).await;
    assert_eq!(opened["summary"]["name"], "t");
    assert_eq!(opened["summary"]["elements"][0]["type"], "text");
    let doc2 = opened["doc"].as_str().unwrap();
    assert_ne!(doc2, doc);
    let a = h.ok("get_template", json!({"doc": doc})).await;
    let b = h.ok("get_template", json!({"doc": doc2})).await;
    assert_eq!(a["template"], b["template"]);
    assert_eq!(a["doc"], doc);
    assert_eq!(a["revision"], 2);
    assert_eq!(b["revision"], 0);
    assert_eq!(a["layout"]["dpi"], 180);
    assert!(a.get("selection").is_none());

    let listed = h.ok("list_templates", json!({"dir": dir.path()})).await;
    assert_eq!(listed[0]["kind"], "strip");
    assert_eq!(
        h.ok("list_documents", json!({})).await["documents"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    h.ok("close_template", json!({"doc": doc2})).await;
    assert_eq!(
        h.ok("list_documents", json!({})).await["documents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let valid = h.ok("validate", json!({"doc": doc})).await;
    assert!(valid["issues"].is_array());
    assert_eq!(valid["rows"][0]["row"], 1);
    assert_eq!(valid["rows"][0]["elements"][0]["element_id"], "text-1");
    assert_eq!(h.ok("undo", json!({"doc": doc})).await["changed"], true);
    assert_eq!(h.ok("redo", json!({"doc": doc})).await["changed"], true);
    assert!(
        h.ok("get_schema", json!({"which": "command"}))
            .await
            .is_object()
    );
    assert!(
        h.ok("get_schema", json!({"which": "template"}))
            .await
            .is_object()
    );
    let fonts = h.ok("list_fonts", json!({"search": "dejavu"})).await;
    assert!(!fonts["families"].as_array().unwrap().is_empty());
    let embed = h.ok("embed_fonts", json!({"doc": doc})).await;
    assert_eq!(embed["embedded"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn errors_are_tool_errors() {
    let h = start(ServerOptions::default()).await;
    let msg = h.err("get_template", json!({"doc": "doc-99"})).await;
    assert!(msg.starts_with("[workspace error]"), "{msg}");

    let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = h.ok("get_template", json!({"doc": doc})).await;
    // The second command fails; the first must not stay applied.
    let msg = h
        .err(
            "apply_commands",
            json!({"doc": doc, "commands": [
                {"op": "add_element", "kind": {"type": "frame", "stroke_mm": 0.3},
                 "bounds": {"x": 0, "y": 0, "w": 5, "h": 5}},
                {"op": "remove_element", "id": "nope"}
            ]}),
        )
        .await;
    assert!(msg.starts_with('['), "{msg}");
    // Unknown op: rejected by parameter parsing.
    h.err(
        "apply_commands",
        json!({"doc": doc, "commands": [{"op": "explode"}]}),
    )
    .await;
    assert_eq!(h.ok("get_template", json!({"doc": doc})).await, before);

    let msg = h.err("new_template", json!({"tape_width_mm": -1})).await;
    assert!(msg.starts_with("[mcp error]"), "{msg}");
    let msg = h
        .err("open_template", json!({"path": "/nonexistent.strip"}))
        .await;
    assert!(msg.starts_with('['), "{msg}");
    let msg = h
        .err("render_preview", json!({"doc": doc, "scale": 0}))
        .await;
    assert!(msg.starts_with("[workspace error]"), "{msg}");
}

#[tokio::test]
async fn root_confines_paths() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let h = start(ServerOptions {
        root: Some(root.path().to_owned()),
        ..ServerOptions::default()
    })
    .await;
    let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
        .as_str()
        .unwrap()
        .to_owned();

    // Relative paths start at the root.
    h.ok("save_template", json!({"doc": doc, "path": "a.json"}))
        .await;
    assert!(root.path().join("a.json").is_file());
    let listed = h.ok("list_templates", json!({"dir": "."})).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    for bad in [
        outside.path().join("b.json").display().to_string(),
        "../b.json".to_owned(),
        "sub/../../b.json".to_owned(),
    ] {
        let msg = h
            .err("save_template", json!({"doc": doc, "path": bad}))
            .await;
        assert!(msg.starts_with("[mcp error]"), "{bad}: {msg}");
    }
    let msg = h
        .err("list_templates", json!({"dir": outside.path()}))
        .await;
    assert!(msg.starts_with("[mcp error]"), "{msg}");
    assert!(!outside.path().join("b.json").exists());
}

#[tokio::test]
async fn add_asset_and_image_element() {
    let root = tempfile::tempdir().unwrap();
    let mut png = Vec::new();
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    std::fs::write(root.path().join("logo.png"), &png).unwrap();
    let h = start(ServerOptions {
        root: Some(root.path().to_owned()),
        ..ServerOptions::default()
    })
    .await;
    let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    let out = h
        .ok(
            "add_asset",
            json!({"doc": doc, "bundle_path": "assets/logo.png", "file": "logo.png"}),
        )
        .await;
    assert_eq!(out["bytes"], png.len());
    let msg = h
        .err(
            "add_asset",
            json!({"doc": doc, "bundle_path": "logo.png", "file": "logo.png"}),
        )
        .await;
    assert!(msg.starts_with("[workspace error]"), "{msg}");
}

/// `new_template` takes a resolution, `set_dpi` changes it with undo, and
/// template outputs show it; the printable area follows it.
#[tokio::test]
async fn resolution_parity() {
    let h = start(ServerOptions::default()).await;
    let created = h
        .ok("new_template", json!({"tape_width_mm": 12, "dpi": 360}))
        .await;
    assert_eq!(created["layout"]["dpi"], 360);
    assert_eq!(created["layout"]["printable_dots"], 150);
    let doc = created["doc"].as_str().unwrap().to_owned();
    let read = h.ok("get_template", json!({"doc": doc})).await;
    assert_eq!(read["template"]["dpi"], 360);
    assert!(read["template"].get("device").is_none());

    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": [{"op": "set_dpi", "dpi": 180}]}),
    )
    .await;
    let read = h.ok("get_template", json!({"doc": doc})).await;
    assert_eq!(read["template"]["dpi"], 180);
    assert_eq!(read["layout"]["printable_dots"], 70);
    let listed = h.ok("list_documents", json!({})).await;
    assert!(listed.to_string().contains("\"dpi\":180"), "{listed}");

    h.ok("undo", json!({"doc": doc})).await;
    let read = h.ok("get_template", json!({"doc": doc})).await;
    assert_eq!(read["template"]["dpi"], 360);

    let msg = h
        .err(
            "apply_commands",
            json!({"doc": doc, "commands": [{"op": "set_dpi", "dpi": 300}]}),
        )
        .await;
    assert!(msg.contains("Unsupported resolution 300 dpi"), "{msg}");
    let msg = h
        .err("new_template", json!({"tape_width_mm": 12, "dpi": 200}))
        .await;
    assert_eq!(msg, "[mcp error]: Unsupported dpi 200, expected 180 or 360");
}

#[tokio::test]
async fn measure_labels_resolves_layout_per_row() {
    let h = start(ServerOptions::default()).await;
    let doc = h
        .ok("new_template", json!({"tape_width_mm": 12.0, "name": "t"}))
        .await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    let commands = json!([
        {"op": "add_field", "field": {"name": "x", "required": true}},
        {"op": "set_length", "length": {"mode": "auto", "min_mm": 0}},
        {"op": "add_element",
         "kind": {"type": "frame", "layout": {"direction": "horizontal", "gap_mm": 1.5}},
         "bounds": {"x": 1, "y": 1, "w": 10, "h": 6}},
        {"op": "add_element", "parent": "frame-1",
         "kind": {"type": "text", "content": "{{ x }}",
                  "font": {"family": "DejaVu Sans"},
                  "size": {"mode": "points", "pt": 12}},
         "bounds": {"x": 0, "y": 0, "w": 20, "h": 5}},
        {"op": "add_element", "parent": "frame-1", "kind": {"type": "frame", "stroke_mm": 0.3},
         "bounds": {"x": 0, "y": 0, "w": 3, "h": 3}},
        {"op": "set_sizing", "id": "frame-1",
         "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}}},
        {"op": "set_sizing", "id": "text-1",
         "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}}}
    ]);
    h.ok("apply_commands", json!({"doc": doc, "commands": commands}))
        .await;

    let out = h
        .ok(
            "measure_labels",
            json!({"doc": doc, "rows": [{"x": "Hi"}, {"x": "Hello world"}, {}]}),
        )
        .await;
    let labels = out["labels"].as_array().unwrap();
    assert_eq!(labels.len(), 3);
    let bounds = |row: &Value, id: &str| {
        row["bounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["element_id"] == id)
            .unwrap()
            .clone()
    };
    let f = |v: &Value| v.as_f64().unwrap();
    for label in &labels[..2] {
        let (group, text, rect) = (
            bounds(label, "frame-1"),
            bounds(label, "text-1"),
            bounds(label, "frame-2"),
        );
        assert_eq!((f(&group["x"]), f(&text["x"])), (1.0, 1.0));
        assert!((f(&rect["x"]) - (f(&text["x"]) + f(&text["w"]) + 1.5)).abs() < 1e-9);
        // Default margins 2 mm each side.
        assert!((f(&label["length_mm"]) - (4.0 + 1.0 + f(&group["w"]))).abs() < 1e-9);
    }
    assert!(f(&labels[1]["length_mm"]) > f(&labels[0]["length_mm"]));
    assert_eq!(labels[2]["row"], 3);
    assert!(labels[2].get("length_mm").is_none());
    assert!(
        labels[2]["error"].as_str().unwrap().starts_with('['),
        "{}",
        labels[2]["error"]
    );

    // The preview renders the same length.
    let preview = h
        .call("render_preview", json!({"doc": doc, "data": {"x": "Hi"}}))
        .await;
    let info: Value = serde_json::from_str(&text(&preview)).unwrap();
    assert_eq!(info["length_mm"], labels[0]["length_mm"]);
}
