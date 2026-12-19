//! Page jobs through the entry points the GUI and MCP server use, against
//! `ippeveprinter`; skipped when it is not installed. No job reaches a real
//! printer or CUPS queue: the printer is addressed by its own URI.

mod support;

use std::path::Path;

use serde_json::json;
use stripsmith_app::{
    Note, PrintOptions, PrintedJob, StatusReport, Workspace, WorkspaceOptions, finish, start,
    status, tape_show,
};
use stripsmith_printer::page::JobState;
use support::ippeve::{EvePrinter, a4_template};

fn workspace() -> Workspace {
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap()
}

/// Options of a plain `print`: no session, paper mismatch allowed.
fn opts_plain() -> PrintOptions {
    PrintOptions {
        allow_tape_mismatch: true,
        ..PrintOptions::default()
    }
}

fn rows(names: &[&str]) -> Vec<stripsmith_app::Row> {
    names
        .iter()
        .map(|n| json!({ "name": n }).as_object().unwrap().clone())
        .collect()
}

/// Prints an open A4 document as the GUI does (a print snapshot without
/// session): two rows give one completed job of two pages and no tape note.
#[test]
fn page_template_prints_without_tape_notes() {
    let Some(eve) = EvePrinter::start("gui") else {
        return;
    };
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("a4.json");
    std::fs::write(&path, a4_template(210.0, 297.0)).unwrap();
    let mut ws = workspace();
    let id = ws.open(&path).unwrap();
    let uri = eve.uri();

    let numbered = rows(&["Ada", "Grace"])
        .into_iter()
        .enumerate()
        .map(|(i, r)| (i + 1, r));
    let snapshot = ws.print_snapshot(&id, numbered.collect()).unwrap();
    // ippeveprinter reports Letter and #10 envelopes loaded: A4 refuses
    // unless the mismatch is allowed.
    let mut opts = PrintOptions {
        auto: true,
        ..PrintOptions::default()
    };
    let e = snapshot.clone().print(Some(&uri), &opts).unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[media mismatch]: Unloaded A4 paper in printer"),
        "{e}"
    );
    assert!(e.is_overridable());
    opts.allow_tape_mismatch = true;
    let out = snapshot
        .print(Some(&uri), &opts)
        .unwrap_or_else(|e| panic!("{e}: {:?}\n{}", e.notes, eve.log()));
    assert!(
        !out.notes
            .iter()
            .any(|n| matches!(n, Note::Warning(w) if w.code == "tape")),
        "{:?}",
        out.notes
    );
    assert!(
        out.notes.iter().any(|n| n
            .to_string()
            .starts_with("[media warning]: Unloaded A4 paper")),
        "{:?}",
        out.notes
    );
    let Some(PrintedJob::Page(job)) = &out.job else {
        panic!("{:?}", out.job);
    };
    assert_eq!(job.pages, 2);
    assert_eq!(job.media, "iso_a4_210x297mm");
    assert_eq!(job.state, JobState::Completed, "{job:?}\n{}", eve.log());
    assert_eq!(eve.documents().len(), 1);

    // A plain print without `auto` needs no session on a page printer.
    let out = ws
        .print(&id, Some(&uri), &rows(&["Ada"]), &opts_plain())
        .unwrap();
    assert_eq!(out.job.unwrap().as_page().unwrap().pages, 1);

    // Sessions, `finish` and tape refuse with one print error.
    for e in [
        start(Some(&uri)).unwrap_err().error,
        finish(Some(&uri), false).unwrap_err().error,
        tape_show(Some(&uri)).unwrap_err(),
    ] {
        assert!(
            e.to_string().starts_with("[print error]: Unsupported ")
                && e.to_string().contains(" on page printer "),
            "{e}"
        );
    }
    let finish_opts = PrintOptions {
        finish: true,
        ..PrintOptions::default()
    };
    let e = ws.print(&id, Some(&uri), &[], &finish_opts).unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[print error]: Unsupported session on page printer"),
        "{e}"
    );

    let StatusReport::Page(report) = status(Some(&uri)).unwrap() else {
        panic!("expected page status");
    };
    assert!(report.capabilities.is_ok());
    assert!(!report.loaded_media().is_empty());
}

#[test]
fn unsupported_size_and_tape_media_refuse() {
    let Some(eve) = EvePrinter::start("refuse") else {
        return;
    };
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("odd.json");
    std::fs::write(&path, a4_template(123.0, 77.0)).unwrap();
    let mut ws = workspace();
    let id = ws.open(&path).unwrap();
    let uri = eve.uri();
    let e = ws
        .print(&id, Some(&uri), &[], &PrintOptions::default())
        .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[print error]: Unsupported page size 123 × 77 mm on printer"),
        "{e}"
    );

    let tape = ws.new_document(12.0, 180, "tape").unwrap();
    let e = ws
        .print(&tape, Some(&uri), &[], &PrintOptions::default())
        .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[print error]: Unsupported tape media on page printer"),
        "{e}"
    );
    assert!(e.notes.is_empty(), "{:?}", e.notes);
}
