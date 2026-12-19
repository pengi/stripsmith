//! Editor document, labelled edits, conflicts, `show_in_editor` and
//! protocol metadata, over streamable HTTP like the GUI host serves them.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use stripsmith_app::{DocId, Workspace, WorkspaceOptions};
use stripsmith_mcp::{HttpEndpoint, ServerOptions, SharedWorkspace, serve_http};

struct Host {
    ws: SharedWorkspace,
    /// Editor document of the workspace.
    doc: DocId,
    endpoint: HttpEndpoint,
    client: RunningService<RoleClient, ()>,
}

/// Serves a workspace whose editor shows an empty 12 mm document, on an
/// ephemeral port.
async fn host(options: ServerOptions) -> Host {
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let doc = ws.new_document(12.0, 180, "host").unwrap();
    ws.set_editor(Some(doc.clone())).unwrap();
    let ws = Arc::new(Mutex::new(ws));
    let endpoint = serve_http(ws.clone(), options, "127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let transport = StreamableHttpClientTransport::from_uri(endpoint.url());
    let client = ().serve(transport).await.unwrap();
    Host {
        ws,
        doc,
        endpoint,
        client,
    }
}

impl Host {
    async fn call(&self, name: &str, args: Value) -> CallToolResult {
        let params = CallToolRequestParams::new(name.to_owned())
            .with_arguments(args.as_object().cloned().unwrap_or_default());
        self.client.call_tool(params).await.unwrap()
    }

    async fn ok(&self, name: &str, args: Value) -> Value {
        let r = self.call(name, args).await;
        assert_ne!(r.is_error, Some(true), "{name}: {}", text(&r));
        serde_json::from_str(&text(&r)).unwrap()
    }

    async fn err(&self, name: &str, args: Value) -> String {
        let r = self.call(name, args).await;
        assert_eq!(r.is_error, Some(true), "{name} succeeded: {}", text(&r));
        text(&r)
    }

    async fn tools(&self) -> Vec<rmcp::model::Tool> {
        self.client.peer().list_all_tools().await.unwrap()
    }

    async fn editor_info(&self) -> Value {
        let list = self.ok("list_documents", json!({})).await;
        list["documents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["pinned"] == true)
            .cloned()
            .expect("editor document listed")
    }

    async fn stop(self) {
        let _ = self.client.cancel().await;
        self.endpoint.shutdown().await;
    }
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .find_map(ContentBlock::as_text)
        .map(|t| t.text.clone())
        .unwrap_or_default()
}

fn rect(x: f64) -> Value {
    json!({"op": "add_element", "kind": {"type": "frame", "stroke": {"width": 0.3}},
           "position": {"x": x, "y": 0}, "size": {"width": 5, "height": 5}})
}

fn with_editor() -> ServerOptions {
    ServerOptions {
        host_editor: true,
        ..ServerOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn editor_alias_labels_and_conflicts() {
    let h = host(with_editor()).await;

    let applied = h
        .ok(
            "apply_commands",
            json!({"doc": "editor", "commands": [rect(0.0)], "label": "add box"}),
        )
        .await;
    assert_eq!(applied["revision"], 1);
    let info = h.editor_info().await;
    assert_eq!(info["id"], h.doc.as_str());
    assert_eq!(info["undo_label"], "AI: add box");

    h.ok(
        "apply_commands",
        json!({"doc": "editor", "commands": [rect(6.0)], "label": "  "}),
    )
    .await;
    assert_eq!(h.editor_info().await["undo_label"], "AI edit");

    // The user edited meanwhile: the agent read revision 0.
    let msg = h
        .err(
            "apply_commands",
            json!({"doc": "editor", "commands": [rect(12.0)], "expected_revision": 0}),
        )
        .await;
    assert_eq!(
        msg,
        "[conflict error]: Expected revision 0, document at revision 2"
    );
    assert_eq!(
        h.ws.lock()
            .unwrap()
            .template(&h.doc)
            .unwrap()
            .elements
            .len(),
        2
    );
    let applied = h
        .ok(
            "apply_commands",
            json!({"doc": h.doc.as_str(), "commands": [rect(12.0)], "expected_revision": 2}),
        )
        .await;
    assert_eq!(applied["revision"], 3);

    // The host publishes the user's selection.
    h.ws.lock()
        .unwrap()
        .set_editor_selection(vec!["frame-2".to_owned()]);
    assert_eq!(h.editor_info().await["selection"], json!(["frame-2"]));
    let t = h.ok("get_template", json!({"doc": "editor"})).await;
    assert_eq!(t["doc"], h.doc.as_str());
    assert_eq!(t["revision"], 3);
    assert_eq!(t["selection"], json!(["frame-2"]));
    assert_eq!(t["template"]["elements"].as_array().unwrap().len(), 3);
    assert!(t["layout"]["printable_dots"].as_u64().unwrap() > 0);

    let msg = h.err("get_template", json!({"doc": "doc-99"})).await;
    assert_eq!(
        msg,
        format!(
            "[workspace error]: Unknown document `doc-99`, editor shows `{}`",
            h.doc
        )
    );

    // A label that already carries the prefix keeps a single one.
    h.ok(
        "apply_commands",
        json!({"doc": "editor", "commands": [rect(18.0)], "label": "AI: nudge"}),
    )
    .await;
    assert_eq!(h.editor_info().await["undo_label"], "AI: nudge");
    h.ok("undo", json!({"doc": "editor"})).await;
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn show_in_editor_needs_host_editor() {
    let h = host(ServerOptions::default()).await;
    assert!(!h.tools().await.iter().any(|t| t.name == "show_in_editor"));
    h.stop().await;

    let h = host(with_editor()).await;
    let tools = h.tools().await;
    let tool = tools.iter().find(|t| t.name == "show_in_editor").unwrap();
    let ann = tool.annotations.as_ref().unwrap();
    assert_eq!(ann.idempotent_hint, Some(true));
    assert_eq!(ann.read_only_hint, Some(false));
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn show_in_editor_refuses_unsaved_editor_document() {
    let h = host(with_editor()).await;
    let dir = tempfile::tempdir().unwrap();
    h.ok(
        "apply_commands",
        json!({"doc": "editor", "commands": [rect(0.0)]}),
    )
    .await;
    let new = h.ok("new_template", json!({"size": 9})).await;
    assert!(new["layout"]["printable_height"].as_f64().unwrap() > 0.0);
    let new = new["doc"].as_str().unwrap().to_owned();

    let msg = h.err("show_in_editor", json!({"doc": new})).await;
    assert_eq!(
        msg,
        "[workspace error]: Editor document has unsaved changes: ask the user to save or discard them"
    );
    assert_eq!(h.ws.lock().unwrap().editor(), Some(&h.doc));

    // The user saves; the switch goes through and the old document closes.
    h.ws.lock()
        .unwrap()
        .save(&h.doc, Some(&dir.path().join("host.strip")))
        .unwrap();
    let shown = h.ok("show_in_editor", json!({"doc": new})).await;
    assert_eq!(shown, json!({"editor": new, "closed": h.doc.as_str()}));
    assert_eq!(
        h.ws.lock().unwrap().editor(),
        Some(&DocId::from(new.as_str()))
    );
    let list = h.ok("list_documents", json!({})).await;
    let docs = list["documents"].as_array().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["id"], new);
    assert_eq!(docs[0]["pinned"], true);
    assert_eq!(docs[0]["selection"], json!([]));

    // Showing the editor document again changes nothing.
    let again = h.ok("show_in_editor", json!({"doc": "editor"})).await;
    assert_eq!(again, json!({"editor": new}));
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tools_have_titles_and_structured_output() {
    let h = host(ServerOptions {
        allow_print: true,
        host_editor: true,
        ..ServerOptions::default()
    })
    .await;
    let tools = h.tools().await;
    for t in &tools {
        assert!(
            t.title.as_deref().is_some_and(|s| !s.is_empty()),
            "{} has no title",
            t.name
        );
    }
    let mut structured: Vec<&str> = tools
        .iter()
        .filter(|t| t.output_schema.is_some())
        .map(|t| t.name.as_ref())
        .collect();
    structured.sort_unstable();
    assert_eq!(
        structured,
        [
            "apply_commands",
            "delete_label_sheet_preset",
            "get_data_rows",
            "get_template",
            "list_documents",
            "list_fonts",
            "list_label_sheet_presets",
            "list_page_sizes",
            "list_tape_products",
            "measure_labels",
            "new_template",
            "open_template",
            "save_label_sheet_preset",
            "set_data_rows",
            "show_data_row",
            "show_in_editor",
            "use_label_sheet_preset",
            "use_printer_paper",
            "validate"
        ]
    );
    for t in tools.iter().filter(|t| t.output_schema.is_some()) {
        let schema = t.output_schema.as_ref().unwrap();
        assert_eq!(schema.get("type"), Some(&json!("object")), "{}", t.name);
    }
    let undo = tools.iter().find(|t| t.name == "undo").unwrap();
    assert_eq!(undo.title.as_deref(), Some("Undo label edit"));
    let idempotent = |name: &str| {
        tools
            .iter()
            .find(|t| t.name == name)
            .and_then(|t| t.annotations.as_ref())
            .and_then(|a| a.idempotent_hint)
    };
    for name in ["get_template", "save_template", "close_template"] {
        assert_eq!(idempotent(name), Some(true), "{name}");
    }
    assert_eq!(idempotent("apply_commands"), None);

    let structured = async |name: &str, args: Value| -> Value {
        let r = h.call(name, args).await;
        assert_ne!(r.is_error, Some(true), "{name}: {}", text(&r));
        let parsed: Value = serde_json::from_str(&text(&r)).unwrap();
        assert!(parsed.is_object(), "{name}");
        assert_eq!(r.structured_content.as_ref(), Some(&parsed), "{name}");
        parsed
    };
    let applied = structured(
        "apply_commands",
        json!({"doc": "editor", "commands": [rect(0.0)]}),
    )
    .await;
    assert_eq!(applied["new_element_ids"], json!(["frame-1"]));
    for (name, args) in [
        ("list_documents", json!({})),
        ("list_fonts", json!({"search": "dejavu"})),
        ("list_tape_products", json!({"search": "TZe-241"})),
        ("validate", json!({"doc": "editor"})),
        ("get_data_rows", json!({"doc": "editor"})),
        ("set_data_rows", json!({"doc": "editor", "rows": []})),
        ("show_data_row", json!({"doc": "editor", "row": 1})),
    ] {
        structured(name, args).await;
    }
    let read = structured("get_template", json!({"doc": "editor"})).await;
    assert_eq!(read["selection"], json!([]));
    assert!(read["layout"]["printable_height"].is_number());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved.strip");
    let path = path.to_str().unwrap();
    h.ok("save_template", json!({"doc": "editor", "path": path}))
        .await;
    let opened = structured("open_template", json!({"path": path})).await;
    assert_eq!(opened["summary"]["elements"][0]["type"], "frame");
    let created = structured("new_template", json!({"size": 9})).await;
    assert_eq!(created["layout"]["printable_height"], 7.05);
    let shown = structured("show_in_editor", json!({"doc": created["doc"]})).await;
    assert_eq!(shown["editor"], created["doc"]);
    assert_eq!(shown["closed"], h.doc.as_str());

    // Content only, so clients that prefer structuredContent keep the image.
    let preview = h
        .call("render_preview", json!({"doc": "editor", "scale": 1}))
        .await;
    assert_ne!(preview.is_error, Some(true), "{}", text(&preview));
    assert!(preview.structured_content.is_none());
    assert!(preview.content[0].as_image().is_some());
    let info: Value = serde_json::from_str(&text(&preview)).unwrap();
    assert!(info["layout"].is_object());
    assert_eq!(info["elements"], json!([]));
    h.stop().await;
}

/// Adds the fields `name` (required) and `dept` to the editor document.
async fn add_fields(h: &Host) {
    h.ok(
        "apply_commands",
        json!({"doc": "editor", "commands": [
            {"op": "add_field", "field": {"name": "name", "when_missing": "required"}},
            {"op": "add_field", "field": {"name": "dept"}}
        ]}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_rows_read_set_append_and_show() {
    let h = host(with_editor()).await;
    add_fields(&h).await;
    let read = h.ok("get_data_rows", json!({"doc": "editor"})).await;
    assert_eq!(
        read,
        json!({"doc": h.doc.as_str(), "revision": 0, "row_count": 1, "shown_row": 1,
               "fields": ["name", "dept"], "rows": [{}]})
    );

    // Empty rows hold nothing to lose: no revision needed, and appending
    // leaves no blank row first.
    let set = h
        .ok(
            "set_data_rows",
            json!({"doc": "editor", "mode": "append",
                   "rows": [{"name": "Tomtenissen", "Namn": "x"}, {"name": 7, "dept": ""}]}),
        )
        .await;
    assert_eq!(
        set,
        json!({"doc": h.doc.as_str(), "revision": 1, "row_count": 2, "shown_row": 1,
               "ignored": ["Namn"]})
    );
    let set = h
        .ok(
            "set_data_rows",
            json!({"doc": h.doc.as_str(), "mode": "append", "shown_row": 3,
                   "rows": [{"name": "Lussekatten Lisa"}]}),
        )
        .await;
    assert_eq!(
        (&set["row_count"], &set["shown_row"]),
        (&json!(3), &json!(3))
    );
    assert_eq!(set["ignored"], json!([]));
    let shown = h
        .ok("show_data_row", json!({"doc": "editor", "row": 2}))
        .await;
    assert_eq!(shown["shown_row"], 2);
    let read = h.ok("get_data_rows", json!({"doc": "editor"})).await;
    assert_eq!(
        read["rows"],
        json!([{"name": "Tomtenissen"}, {"name": "7"}, {"name": "Lussekatten Lisa"}])
    );
    assert_eq!(read["revision"], shown["revision"]);

    // Rows are session data of one document.
    let info = h.editor_info().await;
    assert_eq!(info["revision"], 1);
    assert_eq!(info["undo_label"], "AI edit");
    let other = h.ok("new_template", json!({"size": 9})).await;
    let read = h.ok("get_data_rows", json!({"doc": other["doc"]})).await;
    assert_eq!(read["rows"], json!([{}]));

    // Rendering takes rows per call, never the document's.
    let r = h.ok("render_preview", json!({"doc": "editor"})).await;
    assert_eq!(r["issues"][0]["code"], "missing_value", "{r}");
    let out = h
        .ok(
            "measure_labels",
            json!({"doc": "editor", "rows": read["rows"]}),
        )
        .await;
    assert_eq!(out["labels"].as_array().unwrap().len(), 1);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_data_rows_refusals_change_nothing() {
    let h = host(with_editor()).await;
    add_fields(&h).await;
    h.ok(
        "set_data_rows",
        json!({"doc": "editor", "rows": [{"name": "Ada"}]}),
    )
    .await;
    let before = h.ok("get_data_rows", json!({"doc": "editor"})).await;
    let rows = json!([{"name": "Bob"}]);
    let stale = "[conflict error]: Expected data rows revision 0, actual 1: read data rows first";
    let source = "[mcp error]: Invalid arguments: give either `rows` or `path`";
    for (args, expected) in [
        (
            json!({"doc": "editor", "rows": rows}),
            "[mcp error]: Missing `expected_revision`: data rows hold values, read them with get_data_rows first",
        ),
        (
            json!({"doc": "editor", "rows": rows, "expected_revision": 0}),
            stale,
        ),
        (
            json!({"doc": "editor", "rows": rows, "expected_revision": 0, "mode": "append"}),
            stale,
        ),
        (json!({"doc": "editor", "expected_revision": 1}), source),
        (
            json!({"doc": "editor", "rows": rows, "path": "a.csv", "expected_revision": 1}),
            source,
        ),
        (
            json!({"doc": "editor", "rows": rows, "expected_revision": 1, "shown_row": 2}),
            "[workspace error]: Unknown data row 2, expected 1 to 1",
        ),
        (
            json!({"doc": "editor", "rows": rows, "expected_revision": 1, "shown_row": 0}),
            "[mcp error]: Invalid data row 0, expected 1 or above",
        ),
        (
            json!({"doc": "editor", "rows": [{"name": ["Bob"]}], "expected_revision": 1}),
            "[data error]: Invalid value for `name` in row 1, expected scalar",
        ),
        (
            json!({"doc": "editor", "rows": [{"Namn": "Bob", "x": "1"}], "expected_revision": 1}),
            "[mcp error]: Unknown columns `Namn`, `x`, expected template fields `name`, `dept`",
        ),
    ] {
        assert_eq!(h.err("set_data_rows", args).await, expected);
    }
    let msg = h
        .err("show_data_row", json!({"doc": "editor", "row": 2}))
        .await;
    assert_eq!(
        msg,
        "[workspace error]: Unknown data row 2, expected 1 to 1"
    );
    assert_eq!(
        h.ok("get_data_rows", json!({"doc": "editor"})).await,
        before
    );

    let set = h
        .ok(
            "set_data_rows",
            json!({"doc": "editor", "rows": rows, "expected_revision": 1}),
        )
        .await;
    assert_eq!(set["revision"], 2);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_rows_files_stay_below_the_root() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let h = host(ServerOptions {
        root: Some(root.path().to_owned()),
        ..with_editor()
    })
    .await;
    add_fields(&h).await;
    let csv = "dept,unused,name\nNavy,x,Grace\n";
    std::fs::write(root.path().join("in.csv"), csv).unwrap();
    std::fs::write(outside.path().join("in.csv"), csv).unwrap();

    let set = h
        .ok("set_data_rows", json!({"doc": "editor", "path": "in.csv"}))
        .await;
    assert_eq!(set["ignored"], json!(["unused"]));
    let saved = h
        .ok(
            "save_data_rows",
            json!({"doc": "editor", "path": "out.csv"}),
        )
        .await;
    let out = root.path().canonicalize().unwrap().join("out.csv");
    assert_eq!(
        saved,
        json!({"path": out.display().to_string(), "row_count": 1})
    );
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "name,dept\nGrace,Navy\n"
    );

    let before = h.ok("get_data_rows", json!({"doc": "editor"})).await;
    for bad in [
        outside.path().join("in.csv").display().to_string(),
        "../in.csv".to_owned(),
    ] {
        let expected = format!("[mcp error]: Invalid path `{bad}`: outside root");
        let args = json!({"doc": "editor", "path": bad, "expected_revision": before["revision"]});
        assert_eq!(h.err("set_data_rows", args).await, expected);
        let args = json!({"doc": "editor", "path": bad});
        assert_eq!(h.err("save_data_rows", args).await, expected);
    }
    assert_eq!(
        std::fs::read_to_string(outside.path().join("in.csv")).unwrap(),
        csv
    );
    let msg = h
        .err(
            "save_data_rows",
            json!({"doc": "editor", "path": "a.strip"}),
        )
        .await;
    assert_eq!(msg, "[mcp error]: Invalid path `a.strip`, expected `.csv`");
    assert!(!root.path().join("a.strip").exists());
    assert_eq!(
        h.ok("get_data_rows", json!({"doc": "editor"})).await,
        before
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn show_in_editor_keeps_data_rows_with_values() {
    let h = host(with_editor()).await;
    add_fields(&h).await;
    h.ok(
        "set_data_rows",
        json!({"doc": "editor", "rows": [{"name": "Ada"}]}),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.strip").display().to_string();
    h.ok("save_template", json!({"doc": "editor", "path": path}))
        .await;
    let new = h.ok("new_template", json!({"size": 9})).await["doc"].clone();

    assert_eq!(
        h.err("show_in_editor", json!({"doc": new})).await,
        "[mcp error]: Editor document has data rows: save them with save_data_rows, then pass `discard_data_rows`"
    );
    let read = h.ok("get_data_rows", json!({"doc": "editor"})).await;
    assert_eq!(read["rows"], json!([{"name": "Ada"}]));
    h.ok("show_in_editor", json!({"doc": "editor"})).await;

    let shown = h
        .ok(
            "show_in_editor",
            json!({"doc": new, "discard_data_rows": true}),
        )
        .await;
    assert_eq!(shown["editor"], new);
    h.stop().await;
}

/// Clients reject a result without a property its schema requires.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_row_tools_describe_their_effect() {
    let h = host(with_editor()).await;
    let tools = h.tools().await;
    let tool = |name: &str| tools.iter().find(|t| t.name == name).unwrap();
    for (name, read_only, destructive, idempotent) in [
        ("get_data_rows", Some(true), None, Some(true)),
        ("set_data_rows", Some(false), Some(true), Some(false)),
        ("show_data_row", Some(false), Some(false), Some(true)),
        ("save_data_rows", Some(false), Some(true), Some(true)),
    ] {
        let ann = tool(name).annotations.as_ref().unwrap();
        assert_eq!(
            (
                ann.read_only_hint,
                ann.destructive_hint,
                ann.idempotent_hint
            ),
            (read_only, destructive, idempotent),
            "{name}"
        );
    }
    for (name, args) in [
        ("get_data_rows", json!({"doc": "editor"})),
        ("set_data_rows", json!({"doc": "editor", "rows": [{}]})),
        ("show_data_row", json!({"doc": "editor", "row": 1})),
    ] {
        let schema = tool(name).output_schema.as_ref().unwrap();
        let result = h.ok(name, args).await;
        let mut required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        required.sort_unstable();
        let returned: Vec<&String> = result.as_object().unwrap().keys().collect();
        assert_eq!(returned, required, "{name}");
        for key in returned {
            assert!(schema["properties"].get(key).is_some(), "{name}: {key}");
        }
    }
    let input = &tool("set_data_rows").input_schema;
    assert_eq!(input.get("required"), Some(&json!(["doc"])));
    h.stop().await;
}
