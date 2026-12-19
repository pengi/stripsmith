//! Label sheet preset tools. The presets file lives in `config_dir()`,
//! which reads `STRIPSMITH_CONFIG_DIR`; setting it in-process needs
//! `unsafe` in edition 2024, so the test re-runs itself as a child process
//! with a temporary configuration directory.

mod common;

use std::process::Command as Process;

use common::{Harness, start};
use serde_json::{Value, json};
use stripsmith_mcp::ServerOptions;

const CHILD: &str = "STRIPSMITH_TEST_CHILD";
const TEST: &str = "presets_validate_against_output_schemas";

/// Calls `tool` and validates its result against the output schema that
/// `tools/list` announces.
async fn valid(h: &Harness, tool: &str, args: Value) -> Value {
    let tools = h.client.peer().list_all_tools().await.unwrap();
    let schema = tools.iter().find(|t| t.name == tool).unwrap();
    let schema = Value::Object(schema.output_schema.as_deref().unwrap().clone());
    let r = h.call(tool, args).await;
    assert_ne!(r.is_error, Some(true), "{tool}: {}", common::text(&r));
    let result = r.structured_content.expect("structured content");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&result)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{tool}: {}\n{result:#}",
        errors.join("\n")
    );
    result
}

#[test]
fn presets_validate_against_output_schemas() {
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::TempDir::new().unwrap();
        let out = Process::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            .env("STRIPSMITH_STATE_DIR", dir.path().join("state"))
            .env("STRIPSMITH_CONFIG_DIR", dir.path().join("config"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(run());
}

async fn new_doc(h: &Harness, args: Value) -> String {
    h.ok("new_template", args).await["doc"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn run() {
    let h = start(ServerOptions::default()).await;
    let empty = valid(&h, "list_label_sheet_presets", json!({})).await;
    assert_eq!(empty["presets"], json!([]));

    let sheet = new_doc(
        &h,
        json!({"label_sheet": {"page_size": "A4", "columns": 2, "rows": 7,
                               "gap": {"x": 2.5}}, "resolution": 600}),
    )
    .await;
    let saved = valid(
        &h,
        "save_label_sheet_preset",
        json!({"doc": sheet, "name": "  Two by seven "}),
    )
    .await;
    assert_eq!(saved["name"], "Two by seven");
    assert_eq!(saved["replaced"], false);
    let error = h
        .err(
            "save_label_sheet_preset",
            json!({"doc": sheet, "name": "Two by seven"}),
        )
        .await;
    assert!(error.contains("exists"), "{error}");
    let again = valid(
        &h,
        "save_label_sheet_preset",
        json!({"doc": sheet, "name": "Two by seven", "replace": true}),
    )
    .await;
    assert_eq!(again["replaced"], true);
    let listed = valid(&h, "list_label_sheet_presets", json!({})).await;
    assert_eq!(listed["presets"][0]["name"], "Two by seven");
    assert_eq!(listed["presets"][0]["layout"]["columns"], 2);

    let tape = new_doc(&h, json!({"size": 12})).await;
    let error = h
        .err("save_label_sheet_preset", json!({"doc": tape, "name": "x"}))
        .await;
    assert!(error.contains("label_sheet"), "{error}");
    let error = h
        .err(
            "use_label_sheet_preset",
            json!({"doc": tape, "name": "Two by seven"}),
        )
        .await;
    assert!(error.contains("label_sheet"), "{error}");

    let other = new_doc(
        &h,
        json!({"label_sheet": {"page_size": "Letter"}, "resolution": 150}),
    )
    .await;
    let used = valid(
        &h,
        "use_label_sheet_preset",
        json!({"doc": other, "name": "Two by seven"}),
    )
    .await;
    assert_eq!(used["changed"], true);
    assert_eq!(used["media"]["columns"], 2);
    assert_eq!(used["media"]["width"], 210.0);
    assert_eq!(used["media"]["resolution"], 150);
    let stale = h
        .err(
            "use_label_sheet_preset",
            json!({"doc": other, "name": "Two by seven", "expected_revision": 0}),
        )
        .await;
    assert!(stale.contains("onflict"), "{stale}");
    let same = valid(
        &h,
        "use_label_sheet_preset",
        json!({"doc": other, "name": "Two by seven"}),
    )
    .await;
    assert_eq!(same["changed"], false);
    let unknown = h
        .err(
            "use_label_sheet_preset",
            json!({"doc": other, "name": "Nope"}),
        )
        .await;
    assert!(unknown.contains("Unknown label sheet preset"), "{unknown}");

    let created = valid(
        &h,
        "new_template",
        json!({"label_sheet": {"preset": "Two by seven"}, "resolution": 200, "output": "raster"}),
    )
    .await;
    let template = h.ok("get_template", json!({"doc": created["doc"]})).await;
    let media = &template["template"]["media"];
    assert_eq!(media["columns"], 2);
    assert_eq!(media["rows"], 7);
    assert_eq!(media["resolution"], 200);
    for (sheet, key) in [
        (json!({"preset": "Two by seven", "columns": 3}), "columns"),
        (json!({"page_size": "A4", "colums": 3}), "colums"),
        (json!({"columns": 3}), "page_size"),
    ] {
        let reply = h.call("new_template", json!({"label_sheet": sheet})).await;
        assert_eq!(reply.is_error, Some(true));
        let text = format!("{:?}", reply.content);
        assert!(text.contains(key), "{key}: {text}");
    }
    let missing = h
        .err("new_template", json!({"label_sheet": {"preset": "Nope"}}))
        .await;
    assert!(missing.contains("Unknown label sheet preset"), "{missing}");

    let deleted = valid(
        &h,
        "delete_label_sheet_preset",
        json!({"name": "Two by seven"}),
    )
    .await;
    assert_eq!(deleted["layout"]["rows"], 7);
    let gone = h
        .err("delete_label_sheet_preset", json!({"name": "Two by seven"}))
        .await;
    assert!(gone.contains("Unknown"), "{gone}");
    let after = valid(&h, "list_label_sheet_presets", json!({})).await;
    assert_eq!(after["presets"], json!([]));
}
