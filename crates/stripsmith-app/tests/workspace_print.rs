//! Prints an open, unsaved document to a `file://` printer.
//!
//! Printer state lives in `STRIPSMITH_STATE_DIR`. Setting environment
//! variables in-process needs `unsafe` in edition 2024, so the test re-runs
//! itself as a child process with the variables set.

use std::path::Path;
use std::process::Command as Process;

use serde_json::json;
use stripsmith_app::{
    FinishAction, Note, PrintOptions, Workspace, WorkspaceOptions, finish, start,
};
use stripsmith_model::{Command, ElementKind, FrameProps, Point, Size, SizeRule, pt_p750w};
use stripsmith_printer::brother::job::encode_finish;
use stripsmith_printer::{JobOptions, PrinterUri};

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
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    let printer = Some(uri.as_str());

    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let id = ws.new_document(12.0, 180, "unsaved").unwrap();
    ws.apply(
        &id,
        vec![
            Command::AddElement {
                kind: ElementKind::Frame(FrameProps::rectangle()),
                size: Size::<SizeRule>::fixed(10.0, 5.0),
                position: Some(Point::new(0.0, 0.0)),
                name: None,
                id: None,
                index: None,
                parent: None,
            },
            // An image without asset path is no image and refuses nothing.
            Command::AddElement {
                kind: ElementKind::Image(Default::default()),
                size: Size::<SizeRule>::fixed(5.0, 5.0),
                position: Some(Point::new(12.0, 0.0)),
                name: None,
                id: None,
                index: None,
                parent: None,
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
    let job = out.job.expect("printed").as_tape().cloned().unwrap();
    assert_eq!(job.labels, 2);
    assert_eq!(job.tape_width_mm, 12.0);
    let out = ws
        .print(&id, printer, &[], &PrintOptions::default())
        .unwrap();
    assert_eq!(out.job.expect("printed").as_tape().unwrap().labels, 1);

    let done = finish(printer, false).unwrap();
    assert_eq!(done.action, FinishAction::FedAndCut);
    assert_eq!(done.session.labels_printed, 3);
    assert_eq!(done.session.jobs, 2);

    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 3);

    // A snapshot prints without the workspace: one job whose last page
    // feeds and cuts, no finish job.
    let snapshot = ws.print_snapshot(&id, vec![(2, rows[1].clone())]).unwrap();
    assert_eq!(snapshot.rows[0].0, 2);
    let auto = PrintOptions {
        auto: true,
        ..PrintOptions::default()
    };
    let out = snapshot.print(printer, &auto).unwrap();
    let job = out.job.expect("printed").as_tape().cloned().unwrap();
    assert!(job.finished);
    assert_eq!(job.labels, 1);
    let bytes = std::fs::read(&dump).unwrap();
    assert_eq!(count_jobs(&bytes), 4);
    let last = &bytes[last_job_start(&bytes)..];
    let finish = encode_finish(&pt_p750w(), &JobOptions::new(12.0)).unwrap();
    assert_ne!(last, finish.bytes.as_slice(), "no finish page");
    // ESC i K 0Ch: no chain printing; the strip keeps its half cut.
    assert!(last.windows(4).any(|w| w == [0x1b, b'i', b'K', 0x0C]));
    let state = stripsmith_app::PrinterStore::unlocked(&sanitized(&uri))
        .load()
        .unwrap();
    assert!(!state.chain_open, "auto leaves no chain open");

    // Two rows auto: one job of two pages.
    let out = ws.print(&id, printer, &rows, &auto).unwrap();
    assert_eq!(out.job.unwrap().as_tape().unwrap().labels, 2);
    let bytes = std::fs::read(&dump).unwrap();
    assert_eq!(count_jobs(&bytes), 5);
    let last = &bytes[last_job_start(&bytes)..];
    assert_eq!(
        last.windows(3).filter(|w| *w == [0x1b, b'i', b'z']).count(),
        2
    );
}

/// Returns the offset of the last job start in a dump.
fn last_job_start(dump: &[u8]) -> usize {
    let mut marker = vec![0u8; 100];
    marker.extend([0x1b, b'@']);
    dump.windows(marker.len())
        .rposition(|w| w == marker.as_slice())
        .unwrap()
}

/// Returns the state name of a printer URI, as `stripsmith` derives it.
fn sanitized(uri: &str) -> String {
    uri.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Prints a 12 mm document with the fake probe reporting `probe`.
fn tape_child(name: &str, probe: &str) -> Option<std::path::PathBuf> {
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

fn rect_document(ws: &mut Workspace, width: f64) -> stripsmith_app::DocId {
    let id = ws.new_document(width, 180, "t").unwrap();
    ws.apply(
        &id,
        vec![Command::AddElement {
            kind: ElementKind::Frame(FrameProps::rectangle()),
            size: Size::<SizeRule>::fixed(10.0, 5.0),
            position: Some(Point::new(0.0, 0.0)),
            name: None,
            id: None,
            index: None,
            parent: None,
        }],
    )
    .unwrap();
    id
}

#[test]
fn tape_attribute_mismatch_needs_override() {
    let Some(dump) = tape_child(
        "tape_attribute_mismatch_needs_override",
        "state=idle,tape=12:fabric:yellow:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    let printer = Some(uri.as_str());
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let id = rect_document(&mut ws, 12.0);
    let auto = PrintOptions {
        auto: true,
        ..PrintOptions::default()
    };

    // Fabric and yellow for a laminated white template: refused.
    let out = ws.print(&id, printer, &[], &auto).unwrap();
    assert!(out.job.is_none());
    let overridable: Vec<_> = out.issues().filter(|i| i.needs_tape_override()).collect();
    assert_eq!(overridable.len(), 2, "{:?}", out.notes);
    assert!(!dump.exists(), "nothing sent");

    // Overridden: printed on the fabric tape, warnings kept.
    let allow = PrintOptions {
        allow_tape_mismatch: true,
        ..auto.clone()
    };
    let out = ws.print(&id, printer, &[], &allow).unwrap();
    assert_eq!(out.job.as_ref().unwrap().as_tape().unwrap().labels, 1);
    assert_eq!(out.issues().filter(|i| i.needs_tape_override()).count(), 2);
    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 1);

    // Another print width refuses even with the override.
    let id9 = rect_document(&mut ws, 9.0);
    let out = ws.print(&id9, printer, &[], &allow).unwrap();
    assert!(out.job.is_none());
    assert!(out.issues().any(|i| i.code == "tape_mismatch"));
    assert_eq!(count_jobs(&std::fs::read(&dump).unwrap()), 1);
}

#[test]
fn tube_with_tape_print_width_is_overridable() {
    // HS 2:1 23.6 mm prints pins 0..128 like 24 mm tape.
    let Some(dump) = tape_child(
        "tube_with_tape_print_width_is_overridable",
        "state=idle,tape=23.6:heat_shrink:white:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    let printer = Some(uri.as_str());
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let id = rect_document(&mut ws, 24.0);
    let allow = PrintOptions {
        auto: true,
        allow_tape_mismatch: true,
        ..PrintOptions::default()
    };
    let out = ws.print(&id, printer, &[], &allow).unwrap();
    let job = out
        .job
        .clone()
        .expect("printed")
        .as_tape()
        .cloned()
        .unwrap();
    assert_eq!(job.tape_width_mm, 23.6);
    assert!(out.issues().any(|i| i.needs_tape_override()));
    let bytes = std::fs::read(&dump).unwrap();
    // ESC i z: media 11h (HS 2:1), full cut on the tube.
    assert!(
        bytes
            .windows(5)
            .any(|w| w[..3] == [0x1b, b'i', b'z'] && w[4] == 0x11)
    );
    assert!(!bytes.windows(4).any(|w| w == [0x1b, b'i', b'K', 0x04]));
}

#[test]
fn finish_option_prints_and_ends_session_without_finish_page() {
    let Some(dump) = tape_child(
        "finish_option_prints_and_ends_session_without_finish_page",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    let printer = Some(uri.as_str());
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let id = rect_document(&mut ws, 12.0);
    let fin = PrintOptions {
        finish: true,
        ..PrintOptions::default()
    };
    let auto = PrintOptions {
        auto: true,
        ..PrintOptions::default()
    };

    // `finish` needs a session.
    let err = ws.print(&id, printer, &[], &fin).unwrap_err().to_string();
    assert!(
        err.starts_with("[session error]: Missing session for printer")
            && err.ends_with("nothing to finish, use `stripsmith auto`"),
        "{err}"
    );
    assert!(!dump.exists(), "nothing sent");

    start(printer).unwrap();
    // `auto` refuses an open session.
    let err = ws.print(&id, printer, &[], &auto).unwrap_err().to_string();
    assert!(err.starts_with("[session error]: Session active"), "{err}");

    let out = ws
        .print(&id, printer, &[], &PrintOptions::default())
        .unwrap();
    let job = out.job.unwrap().as_tape().cloned().unwrap();
    assert!(!job.finished && job.ended_session.is_none());

    // The label left waiting is pushed out by the first page; the last
    // page feeds and cuts and the session ends.
    let rows: Vec<_> = (0..2)
        .map(|_| json!({}).as_object().unwrap().clone())
        .collect();
    let out = ws.print(&id, printer, &rows, &fin).unwrap();
    let job = out.job.expect("printed").as_tape().cloned().unwrap();
    assert!(job.finished);
    assert_eq!(job.labels, 2);
    let ended = job.ended_session.expect("session ended");
    assert_eq!((ended.labels_printed, ended.jobs), (3, 2));

    let bytes = std::fs::read(&dump).unwrap();
    assert_eq!(count_jobs(&bytes), 2, "no finish job");
    let last = &bytes[last_job_start(&bytes)..];
    let modes: Vec<u8> = last
        .windows(4)
        .filter(|w| w[..3] == [0x1b, b'i', b'K'])
        .map(|w| w[3])
        .collect();
    // ESC i K bit 08h: no chain printing, on the last page only.
    assert_eq!(modes, [0x04, 0x0C], "{modes:x?}");

    let state = stripsmith_app::PrinterStore::unlocked(&sanitized(&uri))
        .load()
        .unwrap();
    assert!(state.session.is_none());
    assert!(!state.chain_open && state.chain_tape_width_mm.is_none());
    let err = finish(printer, false).unwrap_err().to_string();
    assert!(err.starts_with("[session error]: Missing session"), "{err}");
}

#[test]
fn notes_before_a_failure_are_kept() {
    // The model warning arises before unconfirmed colours refuse the job.
    let Some(dump) = tape_child("notes_before_a_failure_are_kept", "model=76,width=12") else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    let printer = Some(uri.as_str());
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let id = rect_document(&mut ws, 12.0);
    let auto = PrintOptions {
        auto: true,
        ..PrintOptions::default()
    };
    let failure = ws.print(&id, printer, &[], &auto).unwrap_err();
    assert!(failure.is_overridable(), "{failure}");
    assert!(
        failure.notes.iter().any(|n| matches!(
            n,
            Note::Warning(w) if w.code == "printer" && w.message.starts_with("Detected Brother PT-P710BT")
        )),
        "{:?}",
        failure.notes
    );
    assert!(!dump.exists(), "nothing sent");
}

/// A missing required value in one of several rows refuses the whole job,
/// in a session too: nothing is sent and the session stays as it was.
#[test]
fn missing_required_value_refuses_job() {
    let Some(dump) = tape_child(
        "missing_required_value_refuses_job",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let uri = PrinterUri::File { path: dump.clone() }.to_string();
    let printer = Some(uri.as_str());
    let fonts =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts],
    })
    .unwrap();
    let id = rect_document(&mut ws, 12.0);
    let code = ElementKind::Qr(stripsmith_model::QrProps {
        data: "{{ name }}".into(),
        ..Default::default()
    });
    let add_field = |name: &str| Command::AddField {
        field: stripsmith_model::Field::new(name),
        index: None,
    };
    ws.apply(
        &id,
        vec![
            add_field("name"),
            add_field("spare"),
            Command::AddElement {
                kind: code,
                size: Size::<SizeRule>::fixed(8.0, 8.0),
                position: Some(Point::new(12.0, 0.0)),
                name: None,
                id: None,
                index: None,
                parent: None,
            },
        ],
    )
    .unwrap();
    let row = |v: serde_json::Value| v.as_object().unwrap().clone();
    let rows = [
        row(json!({"name": "Ada", "spare": "x"})),
        row(json!({"name": " ", "spare": "x"})),
        row(json!({"name": "Alan", "spare": null})),
    ];
    let refused = |ws: &mut Workspace, opts: &PrintOptions| {
        let out = ws.print(&id, printer, &rows, opts).unwrap();
        assert!(out.job.is_none());
        let errors: Vec<String> = out
            .issues()
            .filter(|i| i.severity == stripsmith_model::Severity::Error)
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            errors,
            [
                "[render error]: Missing value for required field `name` (row 2)",
                "[render error]: Missing value for required field `spare` (row 3)",
            ]
        );
    };
    let auto = PrintOptions {
        auto: true,
        allow_tape_mismatch: true,
        ..PrintOptions::default()
    };
    refused(&mut ws, &auto);
    assert!(!dump.exists(), "nothing sent");

    start(printer).unwrap();
    let out = ws
        .print(&id, printer, &rows[..1], &PrintOptions::default())
        .unwrap();
    assert!(out.job.is_some());
    let sent = std::fs::read(&dump).unwrap();
    let load = || {
        let state = stripsmith_app::PrinterStore::unlocked(&sanitized(&uri))
            .load()
            .unwrap();
        serde_json::to_value(state).unwrap()
    };
    let before = load();
    refused(&mut ws, &PrintOptions::default());
    refused(
        &mut ws,
        &PrintOptions {
            finish: true,
            ..PrintOptions::default()
        },
    );
    assert_eq!(std::fs::read(&dump).unwrap(), sent, "nothing sent");
    assert_eq!(load(), before, "session unchanged");
}
