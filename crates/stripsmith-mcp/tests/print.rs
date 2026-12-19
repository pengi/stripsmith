//! Prints through the server to a `file://` printer.
//!
//! Printer state lives in `STRIPSMITH_STATE_DIR`. Setting environment
//! variables in-process needs `unsafe` in edition 2024, so the test re-runs
//! itself as a child process with the variables set.

mod common;

use std::path::Path;
use std::process::Command as Process;

use common::{start, text, text_and_rect};
use serde_json::{Value, json};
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
        let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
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
            let doc = h.ok("new_template", json!({ "size": width })).await["doc"]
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
        let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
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
        let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        let msg = h.err("print_auto", json!({"doc": doc})).await;
        assert!(
            msg.starts_with("[printer error]: Unsupported printer model"),
            "{msg}"
        );
        assert!(msg.contains(url), "{msg}");
        let msg = h.err("use_loaded_tape", json!({"doc": doc})).await;
        assert!(
            msg.starts_with("[printer error]: Unsupported printer model") && msg.contains(url),
            "{msg}"
        );
    });
    assert!(!dump.exists());
}

/// Starts a server on the child's `file://` printer and returns it with a
/// new 12 mm, 180 dpi document holding a text and a rectangle.
async fn server_with_doc(dump: &Path) -> (common::Harness, String) {
    let uri = PrinterUri::File {
        path: dump.to_owned(),
    }
    .to_string();
    let h = start(ServerOptions {
        allow_print: true,
        printer: Some(uri),
        ..ServerOptions::default()
    })
    .await;
    let doc = h
        .ok("new_template", json!({"size": 12, "resolution": 180}))
        .await["doc"]
        .as_str()
        .unwrap()
        .to_owned();
    h.ok(
        "apply_commands",
        json!({"doc": doc, "commands": text_and_rect()}),
    )
    .await;
    (h, doc)
}

#[test]
fn use_loaded_tape_sets_tape_and_resolution() {
    // A PT-P900W (360 dpi) with 24 mm yellow tape.
    let Some(dump) = child_with_probe(
        "use_loaded_tape_sets_tape_and_resolution",
        "state=idle,model=6F,tape=24:laminated:yellow:black",
    ) else {
        return;
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (h, doc) = server_with_doc(&dump).await;
        let before = h.ok("get_template", json!({"doc": doc})).await;
        let rect_h = before["template"]["elements"][1]["size"]["height"]
            .as_f64()
            .unwrap();
        let out = h.ok("use_loaded_tape", json!({"doc": doc})).await;
        assert_eq!(out["changed"], true);
        assert_eq!(out["scaled"], true);
        assert_eq!(
            (
                out["resolution"].as_u64(),
                out["previous_media"]["resolution"].as_u64()
            ),
            (Some(360), Some(180))
        );
        assert_eq!(out["tape_source"], "detected");
        assert_eq!(out["tape"]["size"], 24.0);
        assert_eq!(out["tape"]["material"]["color"], "yellow");
        assert_eq!(out["previous_media"]["size"], 12.0);
        assert!(
            out["products"]
                .as_array()
                .unwrap()
                .contains(&json!("TZe-651")),
            "{out}"
        );
        let after = h.ok("get_template", json!({"doc": doc})).await;
        assert_eq!(after["template"]["media"]["resolution"], 360);
        // 12 mm tape prints 10.58 mm and 24 mm tape 22.57 mm at 360 dpi.
        let printable = |t: &Value| {
            t["template"]["media"]["printable"]["size"]
                .as_f64()
                .unwrap()
        };
        assert_eq!((printable(&before), printable(&after)), (9.87, 22.57));
        let scaled = after["template"]["elements"][1]["size"]["height"]
            .as_f64()
            .unwrap();
        assert!((scaled - rect_h * 22.57 / 10.58).abs() < 1e-6, "{scaled}");

        // Matching already: nothing applies.
        let again = h.ok("use_loaded_tape", json!({"doc": doc})).await;
        assert_eq!(again["changed"], false);
        assert_eq!(again["revision"], out["revision"]);

        // One undo step restores tape and resolution.
        h.ok("undo", json!({"doc": doc})).await;
        let undone = h.ok("get_template", json!({"doc": doc})).await;
        assert_eq!(undone["template"]["media"]["resolution"], 180);
        assert_eq!(undone["template"]["media"]["size"], 12.0);

        // Scale off: the layout keeps its size.
        let out = h
            .ok("use_loaded_tape", json!({"doc": doc, "scale": false}))
            .await;
        assert_eq!(out["scaled"], false);
        let kept = h.ok("get_template", json!({"doc": doc})).await;
        assert_eq!(kept["template"]["elements"][1]["size"]["height"], rect_h);
    });
    assert!(!dump.exists(), "nothing printed");
}

#[test]
fn use_loaded_tape_needs_confirmed_colours() {
    let Some(dump) = child_with_probe(
        "use_loaded_tape_needs_confirmed_colours",
        "state=idle,width=9",
    ) else {
        return;
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (h, doc) = server_with_doc(&dump).await;
        let msg = h.err("use_loaded_tape", json!({"doc": doc})).await;
        assert_eq!(
            msg,
            "[tape error]: Unconfirmed tape colours for 9 mm tape: call set_loaded_tape first"
        );
        h.ok("set_loaded_tape", json!({"product": "TZe-621"})).await;
        let out = h.ok("use_loaded_tape", json!({"doc": doc})).await;
        assert_eq!(out["tape_source"], "confirmed");
        assert_eq!(out["resolution"], 180);
        assert_eq!(out["tape"]["size"], 9.0);
        assert_eq!(out["tape"]["material"]["color"], "yellow");
        assert!(
            out["products"]
                .as_array()
                .unwrap()
                .contains(&json!("TZe-621"))
        );
    });
}

#[test]
fn use_loaded_tape_refuses_unreachable_printer() {
    let Some(dump) = child_with_probe("use_loaded_tape_refuses_unreachable_printer", "unreachable")
    else {
        return;
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (h, doc) = server_with_doc(&dump).await;
        let msg = h.err("use_loaded_tape", json!({"doc": doc})).await;
        assert!(msg.starts_with("[printer error]: Cannot reach `"), "{msg}");
        let t = h.ok("get_template", json!({"doc": doc})).await;
        assert_eq!(t["template"]["media"]["size"], 12.0);
    });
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
        let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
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

#[test]
fn warnings_before_a_failure_reach_error_text() {
    // The model warning arises before the unconfirmed colours refuse the job.
    let Some(dump) = child_with_probe(
        "warnings_before_a_failure_reach_error_text",
        "state=idle,model=76,width=12",
    ) else {
        return;
    };
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (h, doc) = server_with_doc(&dump).await;
        h.ok("start_session", json!({})).await;
        let msg = h.err("print_labels", json!({"doc": doc})).await;
        assert_eq!(
            msg,
            "[tape mismatch]: Unconfirmed tape colours for 12 mm tape: \
             run `stripsmith tape set` or allow mismatch\n\
             [printer warning]: Detected Brother PT-P710BT, configured Brother PT-P750W: \
             printing uses detected model"
        );
    });
    assert!(!dump.exists(), "nothing printed");
}

// Needs a FIFO; Git Bash's `mkfifo` on Windows creates a file that never
// blocks a writer.
#[cfg(unix)]
#[test]
fn print_waiting_for_printer_leaves_runtime_free() {
    let Some(dump) = child_with_probe("print_waiting_for_printer_leaves_runtime_free", "") else {
        return;
    };
    // Opening a FIFO for writing blocks until a reader opens it, like a
    // printer that does not answer.
    let fifo = dump.with_file_name("printer.fifo");
    assert!(
        Process::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let (release, released) = std::sync::mpsc::channel::<()>();
    let reader = {
        let fifo = fifo.clone();
        // Releases the print once the test is done, at the latest after
        // 10 s, so a blocked runtime fails the test instead of hanging it.
        std::thread::spawn(move || {
            let waited = released.recv_timeout(std::time::Duration::from_secs(10));
            (waited.is_ok(), std::fs::read(&fifo).unwrap())
        })
    };
    // One worker: a print running on it would leave none for other calls.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let h = start(ServerOptions {
            allow_print: true,
            printer: Some(PrinterUri::File { path: fifo.clone() }.to_string()),
            ..ServerOptions::default()
        })
        .await;
        let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        h.ok(
            "apply_commands",
            json!({"doc": doc, "commands": text_and_rect()}),
        )
        .await;
        let peer = h.client.peer().clone();
        let params = rmcp::model::CallToolRequestParams::new("print_auto")
            .with_arguments(json!({"doc": doc}).as_object().cloned().unwrap());
        let printing = tokio::spawn(async move { peer.call_tool(params).await.unwrap() });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        let docs = h.ok("list_documents", json!({})).await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(docs["documents"].as_array().unwrap().len(), 1);
        assert!(!printing.is_finished(), "print did not wait for the reader");
        release.send(()).unwrap();
        let printed = printing.await.unwrap();
        assert_ne!(printed.is_error, Some(true), "{}", common::text(&printed));
    });
    let (in_time, bytes) = reader.join().unwrap();
    assert!(in_time, "released by timeout");
    assert_eq!(count_jobs(&bytes), 1);
}

/// A row that lacks a required value refuses the whole job, in a session
/// too; the reply names the field and the row.
#[test]
fn missing_required_value_refuses_job() {
    let Some(dump) = child_with_probe(
        "missing_required_value_refuses_job",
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
        let doc = h.ok("new_template", json!({"size": 12})).await["doc"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut commands = text_and_rect();
        commands[0]["field"]["when_missing"] = json!("required");
        h.ok("apply_commands", json!({"doc": doc, "commands": commands}))
            .await;
        let args = json!({"doc": doc, "rows": [{"x": "Ada"}, {"x": ""}]});
        let refused = |r: rmcp::model::CallToolResult| {
            assert_eq!(r.is_error, Some(true));
            assert_eq!(
                text(&r),
                "[print error]: Refused job, nothing printed: fix the issues below"
            );
            let out = &r.content[1].as_text().unwrap().text;
            let out: serde_json::Value = serde_json::from_str(out).unwrap();
            let errors: Vec<_> = out["notes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|n| n["severity"] == "error")
                .map(|n| (&n["code"], &n["message"], &n["row"]))
                .collect();
            assert_eq!(
                errors,
                [(
                    &json!("missing_value"),
                    &json!("Missing value for required field `x`"),
                    &json!(2)
                )]
            );
        };
        refused(h.call("print_auto", args.clone()).await);
        h.ok("start_session", json!({})).await;
        let before = h.ok("printer_status", json!({})).await;
        refused(h.call("print_labels", args).await);
        let after = h.ok("printer_status", json!({})).await;
        assert_eq!(after["state"], before["state"]);
        assert!(!dump.exists(), "nothing sent");
    });
}
