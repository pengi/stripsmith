//! Page jobs through the entry points the GUI and MCP server use, against
//! `ippeveprinter` (skipped when it is not installed) or an in-process IPP
//! responder. No job reaches a real printer or CUPS queue: the printer is
//! addressed by its own URI.

#[path = "../../stripsmith-printer/tests/support/responder.rs"]
mod responder;
mod support;

use std::path::Path;

use responder::{Responder, reply};
use serde_json::json;
use stripsmith_app::{
    Note, PrintOptions, PrintedJob, StatusReport, Workspace, WorkspaceOptions, finish, start,
    status, tape_show,
};
use stripsmith_model::PageOutput;
use stripsmith_printer::ipp::{IppValue, Message, group, op};
use stripsmith_printer::page::DocumentFormat;
use stripsmith_printer::page::JobState;
use support::ippeve::{EvePrinter, a4_template, page_template};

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

/// Prints one A4 page of `output` on `eve` and returns the job, the notes
/// and the spooled document.
fn print_one(
    eve: &EvePrinter,
    output: &str,
) -> (stripsmith_app::PageJob, Vec<Note>, std::path::PathBuf) {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("a4.json");
    std::fs::write(&path, page_template(210.0, 297.0, output)).unwrap();
    let mut ws = workspace();
    let id = ws.open(&path).unwrap();
    let out = ws
        .print(&id, Some(&eve.uri()), &rows(&["Ada"]), &opts_plain())
        .unwrap_or_else(|e| panic!("{e}: {:?}\n{}", e.notes, eve.log()));
    let Some(PrintedJob::Page(job)) = out.job else {
        panic!("{:?}", out.job);
    };
    assert_eq!(job.state, JobState::Completed, "{job:?}\n{}", eve.log());
    let docs = eve.documents();
    assert_eq!(docs.len(), 1, "{docs:?}");
    (job, out.notes, docs[0].clone())
}

/// Vector output to a printer that takes PDF sends a vector PDF: glyph
/// outlines as forms, no full-page bitmap.
#[test]
fn vector_page_sends_vector_pdf() {
    let Some(eve) = EvePrinter::start("vector") else {
        return;
    };
    let (job, notes, doc) = print_one(&eve, "vector");
    assert_eq!(job.output, PageOutput::Vector);
    assert_eq!(job.format, DocumentFormat::Pdf);
    assert_eq!(job.dpi, 300);
    // Paper and margin warnings only.
    assert!(
        !notes.iter().any(|n| n.to_string().contains("vector")),
        "{notes:?}"
    );
    assert_eq!(doc.extension().unwrap(), "pdf");
    let data = std::fs::read(&doc).unwrap();
    let has = |needle: &[u8]| data.windows(needle.len()).any(|w| w == needle);
    assert!(data.starts_with(b"%PDF-1.4"));
    assert!(has(b"/Subtype /Form"));
    assert!(!has(b"/Decode [1 0]"));
    let shown = serde_json::to_value(&job).unwrap();
    assert_eq!(shown["output"], "vector");
    assert_eq!(shown["format"], "application/pdf");
}

/// Vector output to a printer without PDF prints PWG raster with a
/// warning.
#[test]
fn vector_page_falls_back_to_raster() {
    let Some(eve) = EvePrinter::start_with_formats("fallback", "image/pwg-raster") else {
        return;
    };
    let (job, notes, doc) = print_one(&eve, "vector");
    assert_eq!(job.output, PageOutput::Raster);
    assert!(
        matches!(job.format, DocumentFormat::PwgRaster(_)),
        "{job:?}"
    );
    let warning = format!("printing raster at {} dpi", job.dpi);
    assert!(
        notes.iter().any(|n| {
            let n = n.to_string();
            n.starts_with("[printer warning]: Unsupported vector output on printer `")
                && n.ends_with(&warning)
        }),
        "{notes:?}"
    );
    assert_eq!(doc.extension().unwrap(), "pwg");
}

/// Raster output prints as before: PWG raster at the template's
/// resolution, no output warning.
#[test]
fn raster_page_is_unchanged() {
    let Some(eve) = EvePrinter::start("raster") else {
        return;
    };
    let (job, notes, doc) = print_one(&eve, "raster");
    assert_eq!(job.output, PageOutput::Raster);
    assert!(
        matches!(job.format, DocumentFormat::PwgRaster(_)),
        "{job:?}"
    );
    assert_eq!(job.dpi, 300);
    assert!(
        !notes.iter().any(|n| n.to_string().contains("vector")),
        "{notes:?}"
    );
    assert_eq!(doc.extension().unwrap(), "pwg");
}

/// A missing required value refuses the whole page job in both outputs;
/// the printer gets no document.
#[test]
fn missing_required_value_refuses_pages() {
    for output in ["vector", "raster"] {
        let Some(eve) = EvePrinter::start(&format!("missing-{output}")) else {
            return;
        };
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("a4.json");
        let mut template: serde_json::Value =
            serde_json::from_str(&page_template(210.0, 297.0, output)).unwrap();
        template["fields"][0]["when_missing"] = json!("required");
        std::fs::write(&path, template.to_string()).unwrap();
        let mut ws = workspace();
        let id = ws.open(&path).unwrap();
        let out = ws
            .print(
                &id,
                Some(&eve.uri()),
                &rows(&["Ada", "", " "]),
                &opts_plain(),
            )
            .unwrap();
        assert!(out.job.is_none());
        let errors: Vec<String> = out.issues().map(ToString::to_string).collect();
        assert_eq!(
            errors,
            [
                "[render error]: Missing value for required field `name` (row 2)",
                "[render error]: Missing value for required field `name` (row 3)",
            ]
        );
        assert!(eve.documents().is_empty(), "{:?}", eve.documents());
    }
}

fn keywords(values: &[&str]) -> Vec<IppValue> {
    values
        .iter()
        .map(|v| IppValue::Keyword((*v).into()))
        .collect()
}

/// Starts a printer with A4 paper and 5 mm margins that takes `format` and
/// lists `scaling` in `print-scaling-supported`. Validate-Job answers with
/// `validate`; jobs complete at once.
fn fake_printer(
    format: &'static str,
    scaling: &'static [&'static str],
    validate: fn() -> Message,
) -> Responder {
    Responder::start(move |m, _| match m.code {
        op::GET_PRINTER_ATTRIBUTES => {
            let mut m = reply(0);
            let g = m.group_mut(group::PRINTER);
            g.push("printer-state", vec![IppValue::Enum(3)]);
            g.push(
                "document-format-supported",
                vec![IppValue::MimeMediaType(format.into())],
            );
            g.push("media-supported", keywords(&["iso_a4_210x297mm"]));
            g.push("media-ready", keywords(&["iso_a4_210x297mm"]));
            g.push("media-col-supported", keywords(&["media-size"]));
            for side in ["top", "bottom", "left", "right"] {
                g.push(
                    &format!("media-{side}-margin-supported"),
                    vec![IppValue::Integer(500)],
                );
            }
            g.push("print-scaling-supported", keywords(scaling));
            m
        }
        op::VALIDATE_JOB => validate(),
        op::PRINT_JOB => {
            let mut m = reply(0);
            let g = m.group_mut(group::JOB);
            g.push("job-id", vec![IppValue::Integer(1)]);
            g.push("job-state", vec![IppValue::Enum(9)]);
            m
        }
        _ => reply(0x0501),
    })
}

/// Pages print whatever the printer answers about scaling, with one warning
/// when it may scale.
#[test]
fn scaling_warns_once() {
    fn accept() -> Message {
        reply(0)
    }
    fn ignore_scaling() -> Message {
        let mut m = reply(1);
        m.group_mut(group::UNSUPPORTED)
            .push("print-scaling", keywords(&["none"]));
        m
    }
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("a4.json");
    std::fs::write(&path, a4_template(210.0, 297.0)).unwrap();
    for (scaling, validate, warns) in [
        (&["auto", "none"][..], accept as fn() -> Message, false),
        (&["auto", "none"], ignore_scaling, true),
        (&["auto"], accept, true),
        (&["auto"], ignore_scaling, true),
    ] {
        let printer = fake_printer("application/pdf", scaling, validate);
        let uri = printer.uri().to_string();
        let mut ws = workspace();
        let id = ws.open(&path).unwrap();
        let out = ws
            .print(&id, Some(&uri), &rows(&["Ada"]), &PrintOptions::default())
            .unwrap();
        assert!(out.job.unwrap().as_page().unwrap().is_completed());
        let notes: Vec<String> = out.notes.iter().map(ToString::to_string).collect();
        let mut expected = Vec::new();
        if warns {
            let StatusReport::Page(report) = status(Some(&uri)).unwrap() else {
                panic!("expected page status");
            };
            expected.push(format!(
                "[printer warning]: Missing scaling control on printer `{}`: page may print scaled",
                report.target.name
            ));
        }
        assert_eq!(notes, expected, "{scaling:?}");
    }
}
