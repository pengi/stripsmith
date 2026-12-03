//! Prints through the server to a `file://` printer.
//!
//! Printer state lives in `STRIPSMITH_STATE_DIR`. Setting environment
//! variables in-process needs `unsafe` in edition 2024, so the test re-runs
//! itself as a child process with the variables set.

mod common;

use std::path::Path;
use std::process::Command as Process;

use common::{start, text_and_rect};
use serde_json::json;
use stripsmith_mcp::ServerOptions;
use stripsmith_printer::PrinterUri;

const CHILD: &str = "STRIPSMITH_TEST_CHILD";

/// Counts job starts (100 NUL bytes, then `ESC @`).
fn count_jobs(dump: &[u8]) -> usize {
    let mut marker = vec![0u8; 100];
    marker.extend([0x1b, b'@']);
    dump.windows(marker.len()).filter(|w| *w == marker).count()
}

#[test]
fn session_print_writes_three_jobs() {
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::TempDir::new().unwrap();
        let out = Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "session_print_writes_three_jobs", "--nocapture"])
            .env(CHILD, dir.path())
            .env("STRIPSMITH_STATE_DIR", dir.path().join("state"))
            .env("STRIPSMITH_CONFIG_DIR", dir.path().join("config"))
            .env_remove("STRIPSMITH_FAKE_PROBE")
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
    let dir = std::env::var_os(CHILD).unwrap();
    let dump = Path::new(&dir).join("dump.bin");
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(uri),
            ..ServerOptions::default()
        })
        .await;
        let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        h.ok(
            "apply_commands",
            json!({"doc": doc, "commands": text_and_rect()}),
        )
        .await;

        // No session yet.
        let msg = h.err("print_labels", json!({"doc": doc})).await;
        assert!(msg.starts_with("[session error]"), "{msg}");

        let started = h.ok("start_session", json!({})).await;
        assert!(started["already_active"].is_null());
        let out = h
            .ok(
                "print_labels",
                json!({"doc": doc, "rows": [{"x": "a"}, {"x": "b"}]}),
            )
            .await;
        assert_eq!(out["job"]["labels"], 2);
        let out = h.ok("print_labels", json!({"doc": doc})).await;
        assert_eq!(out["job"]["labels"], 1);
        let done = h.ok("finish_session", json!({})).await;
        assert_eq!(done["action"], "fed_and_cut");

        let status = h.ok("printer_status", json!({})).await;
        assert!(status["state"]["session"].is_null());
    });
    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 3);
}

/// Re-runs test `name` in a child process with temporary state and config
/// directories and `probe` as fake probe answer. Returns the dump path
/// inside the child, `None` in the parent after the child passed.
fn child_with_probe(name: &str, probe: &str) -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os(CHILD) {
        return Some(Path::new(&dir).join("dump.bin"));
    }
    let dir = tempfile::TempDir::new().unwrap();
    let out = Process::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, dir.path())
        .env("STRIPSMITH_STATE_DIR", dir.path().join("state"))
        .env("STRIPSMITH_CONFIG_DIR", dir.path().join("config"))
        .env("STRIPSMITH_FAKE_PROBE", probe)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    None
}

#[test]
fn allow_tape_mismatch_overrides_colour_not_width() {
    let Some(dump) = child_with_probe(
        "allow_tape_mismatch_overrides_colour_not_width",
        "state=idle,tape=12:laminated:yellow:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(uri),
            ..ServerOptions::default()
        })
        .await;
        let mut docs = Vec::new();
        for width in [12, 9] {
            let doc = h
                .ok("new_template", json!({ "tape_width_mm": width }))
                .await["doc"]
                .as_str()
                .unwrap()
                .to_owned();
            h.ok(
                "apply_commands",
                json!({"doc": doc, "commands": text_and_rect()}),
            )
            .await;
            docs.push(doc);
        }
        let (doc, doc9) = (&docs[0], &docs[1]);

        // Yellow tape for a white template: refused, the reply names the
        // override.
        let msg = h.err("print_auto", json!({"doc": doc})).await;
        assert!(msg.contains("allow_tape_mismatch"), "{msg}");
        assert!(!dump.exists(), "nothing sent");

        // Overridden: printed, the warning stays in the outcome.
        let out = h
            .ok(
                "print_auto",
                json!({"doc": doc, "allow_tape_mismatch": true}),
            )
            .await;
        assert_eq!(out["job"]["labels"], 1);
        let notes = out["notes"].as_array().unwrap();
        assert!(
            notes
                .iter()
                .any(|n| n["code"] == "tape_attribute_mismatch" && n["severity"] == "warning"),
            "{notes:?}"
        );
        assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 1);

        // print_labels takes the same parameter.
        h.ok("start_session", json!({})).await;
        h.err("print_labels", json!({"doc": doc})).await;
        let out = h
            .ok(
                "print_labels",
                json!({"doc": doc, "allow_tape_mismatch": true}),
            )
            .await;
        assert_eq!(out["job"]["labels"], 1);
        h.ok("finish_session", json!({"defer": true})).await;

        // Another print width refuses even with the override.
        let msg = h
            .err(
                "print_auto",
                json!({"doc": doc9, "allow_tape_mismatch": true}),
            )
            .await;
        assert!(msg.starts_with("[print error]: Refused job"), "{msg}");
        assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 2);
    });
}

#[test]
fn print_labels_finish_ends_session_in_one_job() {
    let Some(dump) = child_with_probe(
        "print_labels_finish_ends_session_in_one_job",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(uri),
            ..ServerOptions::default()
        })
        .await;
        let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        h.ok(
            "apply_commands",
            json!({"doc": doc, "commands": text_and_rect()}),
        )
        .await;

        // Nothing to finish without a session.
        let msg = h
            .err("print_labels", json!({"doc": doc, "finish": true}))
            .await;
        assert!(msg.starts_with("[session error]: Missing session"), "{msg}");

        h.ok("start_session", json!({})).await;
        let out = h.ok("print_labels", json!({"doc": doc})).await;
        assert!(out["job"]["ended_session"].is_null());
        let out = h
            .ok(
                "print_labels",
                json!({"doc": doc, "rows": [{"x": "a"}, {"x": "b"}], "finish": true}),
            )
            .await;
        assert_eq!(out["job"]["finished"], true);
        assert_eq!(out["job"]["ended_session"]["labels_printed"], 3);
        assert_eq!(out["job"]["ended_session"]["jobs"], 2);

        let status = h.ok("printer_status", json!({})).await;
        assert!(status["state"]["session"].is_null());
        assert_eq!(status["state"]["chain_open"], false);
    });
    // Two print jobs, no finish job.
    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 2);
}

#[test]
fn printer_status_reports_unsupported_model_with_link() {
    let Some(dump) = child_with_probe(
        "printer_status_reports_unsupported_model_with_link",
        "state=idle,model=7A,make=Brother PT-D800W",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(uri),
            ..ServerOptions::default()
        })
        .await;
        let status = h.ok("printer_status", json!({})).await;
        let model = &status["probe"]["model"];
        assert_eq!(
            model["error"],
            "[printer error]: Unsupported printer model `Brother PT-D800W` (status code 7Ah)"
        );
        let url = model["issue_url"].as_str().unwrap();
        assert!(
            url.starts_with(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues/new?title=")),
            "{url}"
        );
        let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        let msg = h.err("print_auto", json!({"doc": doc})).await;
        assert!(
            msg.starts_with("[printer error]: Unsupported printer model"),
            "{msg}"
        );
        assert!(msg.contains(url), "{msg}");
    });
    assert!(!dump.exists());
}

#[test]
fn detected_model_without_half_cut_prints_full_cuts() {
    let Some(dump) = child_with_probe(
        "detected_model_without_half_cut_prints_full_cuts",
        "state=idle,model=76,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(uri),
            ..ServerOptions::default()
        })
        .await;
        let status = h.ok("printer_status", json!({})).await;
        assert_eq!(status["probe"]["model"]["device"], "brother-pt-p710bt");
        assert_eq!(status["probe"]["model"]["supports_half_cut"], false);
        let warnings = status["warnings"].to_string();
        assert!(
            warnings.contains("Detected Brother PT-P710BT"),
            "{warnings}"
        );
        let doc = h.ok("new_template", json!({"tape_width_mm": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        h.ok(
            "apply_commands",
            json!({"doc": doc, "commands": text_and_rect()}),
        )
        .await;
        let out = h
            .ok(
                "print_auto",
                json!({"doc": doc, "rows": [{"x": "a"}, {"x": "b"}]}),
            )
            .await;
        assert_eq!(out["job"]["labels"], 2);
        let notes = out["notes"].to_string();
        assert!(
            notes.contains("Unsupported half cut on Brother PT-P710BT: full cuts between labels"),
            "{notes}"
        );
    });
    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 1);
}
