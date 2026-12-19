//! Page jobs through the entry points the GUI and MCP server use, against
//! `ippeveprinter` (skipped when it is not installed) or an in-process IPP
//! responder. No job reaches a real printer or CUPS queue: the printer is
//! addressed by its own URI.

#[path = "support/fake.rs"]
mod fake;
mod support;

use std::path::Path;

use fake::responder::reply;
use fake::{Fake, keywords};
use serde_json::json;
use stripsmith_app::{
    Note, PrintOptions, PrintSnapshot, PrintedJob, PrintedPages, StatusReport, Workspace,
    WorkspaceOptions, finish, start, status, tape_show,
};
use stripsmith_model::{Bitmap, Command, Media, PageOutput, Severity, Template};
use stripsmith_printer::ipp::{Message, group, op};
use stripsmith_printer::page::{DocumentFormat, JobMedia, JobState, Margins, RasterType, pwg};
use stripsmith_render::pdf::{self, Paper};
use stripsmith_render::{
    FillFromStart, Rasterizer, RenderTarget, Renderer, RendererOptions, Scene, ScenePage,
    SheetLayout,
};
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
    assert_eq!(job.content, PrintedPages::Pages { pages: 2 });
    assert_eq!(job.media, "iso_a4_210x297mm");
    assert_eq!(job.state, JobState::Completed, "{job:?}\n{}", eve.log());
    assert_eq!(eve.documents().len(), 1);

    // A plain print without `auto` needs no session on a page printer.
    let out = ws
        .print(&id, Some(&uri), &rows(&["Ada"]), &opts_plain())
        .unwrap();
    let content = out.job.unwrap().as_page().unwrap().content;
    assert_eq!(content, PrintedPages::Pages { pages: 1 });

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

    let label: Media = serde_json::from_value(json!(
        {"type": "label", "width": 60, "height": 40}
    ))
    .unwrap();
    ws.apply(&tape, vec![Command::SetMedia { media: label }])
        .unwrap();
    let e = ws
        .print(&tape, Some(&uri), &[], &PrintOptions::default())
        .unwrap_err();
    let e_text = e.to_string();
    assert!(
        e_text.starts_with("[print error]: Unsupported label media on page printer")
            && e_text.ends_with(", expected page or label_sheet media"),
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
        let printer = Fake {
            scaling,
            validate,
            ..Fake::default()
        }
        .start();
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

/// Returns a label sheet of 2 × 3 labels on A4, or 3 × 2 turned, whose
/// size differs from the paper by `off` mm, with the first `names` as rows.
/// The text is bound to the required field `name`.
fn sheet_snapshot(output: &str, turned: bool, off: f64, names: &[&str]) -> PrintSnapshot {
    let mut template: Template = serde_json::from_value(json!({
        "name": "Labels",
        "media": {
            "type": "label_sheet", "width": 210.0 + off, "height": 297.0 + off,
            "columns": 2, "rows": 3,
            "gap": {"x": 2, "y": 3},
            "sheet_margins": {"left": 4, "right": 5, "top": 6, "bottom": 7},
            "label_margins": {"left": 1, "right": 2, "top": 3, "bottom": 1.5},
            "resolution": 300, "output": output
        },
        "fields": [{"name": "name", "when_missing": "required"}],
        "elements": [
            {
                "id": "text", "position": {"x": 2, "y": 2},
                "size": {"width": 60, "height": 20},
                "kind": {"type": "text", "content": "{{ name }}", "size": 30}
            },
            {
                "id": "corner", "position": {"x": 0, "y": 0},
                "size": {"width": 2, "height": 1}, "kind": {"type": "frame", "fill": true}
            }
        ]
    }))
    .unwrap();
    if turned {
        let sheet = template.media.as_label_sheet().unwrap().turned();
        template.media = Media::LabelSheet(sheet);
    }
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("sheet.json");
    std::fs::write(&path, serde_json::to_string(&template).unwrap()).unwrap();
    let mut ws = workspace();
    let id = ws.open(&path).unwrap();
    let rows = rows(names).into_iter().enumerate();
    ws.print_snapshot(&id, rows.map(|(i, r)| (i + 1, r)).collect())
        .unwrap()
}

fn a4_media() -> JobMedia {
    JobMedia {
        name: "iso_a4_210x297mm".into(),
        width: 21000,
        height: 29700,
        margins: Margins {
            top: 500,
            bottom: 500,
            left: 500,
            right: 500,
        },
    }
}

/// Returns `src` on A4 at 300 dpi, centred in whole dots.
fn centred(src: &Bitmap) -> Bitmap {
    let (w, h) = a4_media().size_dots(300);
    let shift = |to: usize, from: usize| (to as isize - from as isize) / 2;
    let (dp, dl) = (shift(w, src.width()), shift(h, src.length()));
    let mut out = Bitmap::new(w, h);
    for line in 0..h {
        for pin in 0..w {
            let l = line.checked_add_signed(-dl).filter(|l| *l < src.length());
            let p = pin.checked_add_signed(-dp).filter(|p| *p < src.width());
            if let (Some(l), Some(p)) = (l, p) {
                out.set(line, pin, src.get(l, p));
            }
        }
    }
    out
}

/// Returns the scene of every row of `snapshot` at 300 dpi.
fn scenes(snapshot: &PrintSnapshot) -> Vec<Scene> {
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    snapshot
        .rows
        .iter()
        .map(|(_, row)| {
            let target = RenderTarget::Page { dpi: 300 };
            renderer
                .scene(&snapshot.template, row, target, &snapshot.resources)
                .unwrap()
                .scene
        })
        .collect()
}

/// Returns the document a job of `snapshot` sends to A4 in `format`,
/// written from the [`ScenePage`]s of its sheets.
fn sheet_document(snapshot: &PrintSnapshot, format: DocumentFormat) -> Vec<u8> {
    let scenes = scenes(snapshot);
    let layout = SheetLayout::new(snapshot.template.media.as_label_sheet().unwrap(), 300).unwrap();
    let pages: Vec<ScenePage<'_>> = layout
        .compose(scenes.len(), &FillFromStart)
        .unwrap()
        .iter()
        .map(|s| layout.page(s, |i| &scenes[i]).unwrap())
        .collect();
    match format {
        DocumentFormat::Pdf => {
            let paper = Paper {
                width_mm: 210.0,
                height_mm: 297.0,
            };
            pdf::write_pages(&pages, paper).unwrap()
        }
        DocumentFormat::PwgRaster(kind) => {
            let mut rasterizer = Rasterizer::new();
            let bitmaps: Vec<Bitmap> = pages
                .iter()
                .map(|p| centred(&p.bitmap(&mut rasterizer).unwrap()))
                .collect();
            pwg::write(&bitmaps, 300, kind, &a4_media())
        }
    }
}

const PWG_BLACK: DocumentFormat = DocumentFormat::PwgRaster(RasterType::Black1);
const EIGHT: [&str; 8] = ["Ada", "Bo", "Cleo", "Dag", "Eva", "Finn", "Gro", "Hal"];

/// Eight labels on sheets of six print as one job of two A4 pages, with the
/// labels on the dots of [`ScenePage`]: vector and raster, portrait and
/// landscape, on paper of the same size and 0.4 mm off.
#[test]
fn label_sheets_print() {
    for (output, format) in [("vector", DocumentFormat::Pdf), ("raster", PWG_BLACK)] {
        for (turned, off) in [(false, 0.0), (true, 0.0), (false, 0.4), (true, -0.4)] {
            let case = format!("{output}, turned {turned}, {off} mm");
            let printer = Fake {
                format: format.mime_type(),
                ..Fake::default()
            }
            .start();
            let snapshot = sheet_snapshot(output, turned, off, &EIGHT);
            let uri = printer.uri().to_string();
            let out = snapshot
                .clone()
                .print(Some(&uri), &PrintOptions::default())
                .unwrap();
            assert!(out.notes.is_empty(), "{case}: {:?}", out.notes);
            let job = out.job.as_ref().unwrap().as_page().unwrap();
            assert_eq!(
                job.content,
                PrintedPages::LabelSheets {
                    labels: 8,
                    pages: 2
                }
            );
            assert_eq!((job.format, job.dpi), (format, 300), "{case}");
            assert_eq!(job.media, "iso_a4_210x297mm");
            let json = serde_json::to_value(out.job.as_ref().unwrap()).unwrap();
            assert_eq!(
                (&json["kind"], &json["labels"], &json["pages"]),
                (&json!("page"), &json!(8), &json!(2))
            );

            let seen = printer.seen();
            let print = seen.iter().find(|s| s.msg.code == op::PRINT_JOB).unwrap();
            let attributes = print.msg.group(group::JOB).unwrap();
            assert_eq!(
                attributes.first("media-col").unwrap().to_string(),
                "{media-size={x-dimension=21000 y-dimension=29700} media-top-margin=500 \
                 media-bottom-margin=500 media-left-margin=500 media-right-margin=500}"
            );
            assert_eq!(attributes.text("print-scaling"), Some("none"));
            // `assert!`: the documents are too large to print.
            assert!(print.doc == sheet_document(&snapshot, format), "{case}");
            if format == DocumentFormat::Pdf {
                let text = String::from_utf8_lossy(&print.doc);
                assert!(text.contains("/Count 2 >>"), "{case}");
            }
        }
    }
}

/// `ippeveprinter` takes the same documents.
#[test]
fn label_sheets_print_on_ippeveprinter() {
    for (output, format) in [("vector", DocumentFormat::Pdf), ("raster", PWG_BLACK)] {
        let Some(eve) = EvePrinter::start(&format!("sheet-{output}")) else {
            return;
        };
        let snapshot = sheet_snapshot(output, output == "raster", 0.0, &EIGHT);
        let out = snapshot
            .clone()
            .print(Some(&eve.uri()), &opts_plain())
            .unwrap_or_else(|e| panic!("{e}: {:?}\n{}", e.notes, eve.log()));
        let job = out.job.as_ref().unwrap().as_page().unwrap();
        assert!(job.is_completed(), "{job:?}\n{}", eve.log());
        assert_eq!((job.content.pages(), job.format), (2, format));
        let docs = eve.documents();
        assert_eq!(docs.len(), 1, "{docs:?}");
        let data = std::fs::read(&docs[0]).unwrap();
        assert!(data == sheet_document(&snapshot, format), "{output}");
    }
}

/// The margin warning compares the printer's margins with sheet plus label
/// margins.
#[test]
fn label_sheet_margins_warn() {
    let printer = Fake::default().start();
    let mut snapshot = sheet_snapshot("vector", false, 0.0, &["Ada"]);
    let Media::LabelSheet(sheet) = &mut snapshot.template.media else {
        panic!("label sheet expected");
    };
    // 4 + 0.5 mm left is too narrow, 5 + 2 mm right is not.
    sheet.label_margins.left = 0.5;
    let uri = printer.uri().to_string();
    let out = snapshot
        .print(Some(&uri), &PrintOptions::default())
        .unwrap();
    assert!(out.job.is_some());
    let notes: Vec<String> = out.notes.iter().map(ToString::to_string).collect();
    assert_eq!(
        notes,
        [
            "[printer warning]: Narrower template margins than printer on A4: left 4.5 mm < 5 mm: ink there may not print"
        ]
    );
}

/// Missing required values refuse all sheets before anything is sent, and a
/// canceled job is an error.
#[test]
fn label_sheets_refuse_and_fail_like_pages() {
    let printer = Fake::default().start();
    let uri = printer.uri().to_string();
    let names = ["Ada", "", "Cleo", "Dag", "Eva", "Finn", "Gro", " "];
    let out = sheet_snapshot("vector", false, 0.0, &names)
        .print(Some(&uri), &PrintOptions::default())
        .unwrap();
    assert!(out.job.is_none());
    let errors: Vec<String> = out
        .issues()
        .filter(|i| i.severity == Severity::Error)
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        errors,
        [
            "[render error]: Missing value for required field `name` (row 2)",
            "[render error]: Missing value for required field `name` (row 8)",
        ]
    );
    assert_eq!(printer.ops(), [op::GET_PRINTER_ATTRIBUTES]);

    let printer = Fake {
        state: 7,
        ..Fake::default()
    }
    .start();
    let uri = printer.uri().to_string();
    let e = sheet_snapshot("vector", false, 0.0, &["Ada"])
        .print(Some(&uri), &PrintOptions::default())
        .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("[print error]: Canceled job 1 on page printer `"),
        "{e}"
    );
}

/// A plain page sends the document of [`pdf::write`].
#[test]
fn plain_pages_keep_their_pdf() {
    let printer = Fake::default().start();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("a4.json");
    std::fs::write(&path, a4_template(210.0, 297.0)).unwrap();
    let mut ws = workspace();
    let id = ws.open(&path).unwrap();
    let rows = rows(&["Ada", "Grace"]).into_iter().enumerate();
    let snapshot = ws
        .print_snapshot(&id, rows.map(|(i, r)| (i + 1, r)).collect())
        .unwrap();
    let scenes = scenes(&snapshot);
    let paper = Paper {
        width_mm: 210.0,
        height_mm: 297.0,
    };
    let expected = pdf::write(&scenes, paper).unwrap();
    let uri = printer.uri().to_string();
    snapshot
        .print(Some(&uri), &PrintOptions::default())
        .unwrap();
    assert!(printer.seen().last().unwrap().doc == expected);
}
