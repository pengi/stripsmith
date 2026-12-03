//! Prints an open, unsaved document to a `file://` printer.
//!
//! Printer state lives in `STRIPSMITH_STATE_DIR`. Setting environment
//! variables in-process needs `unsafe` in edition 2024, so the test re-runs
//! itself as a child process with the variables set.

use std::path::Path;
use std::process::Command as Process;

use serde_json::json;
use stripsmith_app::{FinishAction, PrintOptions, Workspace, WorkspaceOptions, finish, start};
use stripsmith_model::{Command, ElementKind, Frame, RectProps};

const CHILD: &str = "STRIPSMITH_TEST_CHILD";

/// Splits a dump at each job start (100 NUL bytes, then `ESC @`).
fn count_jobs(dump: &[u8]) -> usize {
    let mut marker = vec![0u8; 100];
    marker.extend([0x1b, b'@']);
    dump.windows(marker.len()).filter(|w| *w == marker).count()
}

#[test]
fn print_open_document_to_file_printer() {
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::TempDir::new().unwrap();
        let out = Process::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "print_open_document_to_file_printer",
                "--nocapture",
            ])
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
    let printer = Some(uri.as_str());

    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let id = ws.new_document(12.0, "unsaved");
    ws.apply(
        &id,
        vec![
            Command::AddElement {
                kind: ElementKind::Rect(RectProps::default()),
                frame: Frame::new(0.0, 0.0, 10.0, 5.0),
                name: None,
                id: None,
                index: None,
            },
            // An image without asset path is no image and refuses nothing.
            Command::AddElement {
                kind: ElementKind::Image(Default::default()),
                frame: Frame::new(12.0, 0.0, 5.0, 5.0),
                name: None,
                id: None,
                index: None,
            },
        ],
    )
    .unwrap();
    assert!(ws.document(&id).unwrap().missing_assets().is_empty());

    // Printing needs a session unless `auto` is set.
    let err = ws
        .print(&id, printer, &[], &PrintOptions::default())
        .unwrap_err();
    assert!(
        err.to_string()
            .starts_with("[session error]: Missing session")
    );

    let started = start(printer).unwrap();
    assert!(started.already_active.is_none());
    assert!(started.warnings.iter().any(|w| w.code == "tape"));

    let rows: Vec<_> = ["a", "b"]
        .iter()
        .map(|v| json!({ "x": v }).as_object().unwrap().clone())
        .collect();
    let out = ws
        .print(&id, printer, &rows, &PrintOptions::default())
        .unwrap();
    let job = out.job.expect("printed");
    assert_eq!(job.labels, 2);
    assert_eq!(job.tape_width_mm, 12.0);
    let out = ws
        .print(&id, printer, &[], &PrintOptions::default())
        .unwrap();
    assert_eq!(out.job.expect("printed").labels, 1);

    let done = finish(printer, false).unwrap();
    assert_eq!(done.action, FinishAction::FedAndCut);
    assert_eq!(done.session.labels_printed, 3);
    assert_eq!(done.session.jobs, 2);

    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 3);

    // A snapshot prints without the workspace: chained job plus finish.
    let snapshot = ws.print_snapshot(&id, vec![(2, rows[1].clone())]).unwrap();
    assert_eq!(snapshot.rows[0].0, 2);
    let auto = PrintOptions {
        auto: true,
        ..PrintOptions::default()
    };
    let out = snapshot.print(printer, &auto).unwrap();
    let job = out.job.expect("printed");
    assert!(job.finished);
    assert_eq!(job.labels, 1);
    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 5);
}
