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
    let uri = format!("file://{}", dump.display());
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
