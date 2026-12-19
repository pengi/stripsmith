//! Reference sheets against the label jobs of the same template: equal
//! requests, and label borders on the dots of the label edges in the
//! documents both jobs send. The printer is an in-process IPP responder or
//! `ippeveprinter` (skipped when it is not installed); no job reaches a
//! real printer or CUPS queue.

#[path = "support/fake.rs"]
mod fake;
mod support;

use std::collections::BTreeSet;

use fake::Fake;
use serde_json::{Value, json};
use stripsmith_app::{
    Failure, PrintOptions, PrintSnapshot, PrintedPages, ReferenceSheetOutcome, Workspace,
    WorkspaceOptions,
};
use stripsmith_model::{Axis, Bitmap, LabelSheetMedia, Media, PageOutput, Template};
use stripsmith_printer::PrinterUri;
use stripsmith_printer::ipp::{group, op};
use stripsmith_printer::page::{DocumentFormat, JobMedia, Margins, RasterType, pwg};
use support::ippeve::EvePrinter;

const PWG_BLACK: DocumentFormat = DocumentFormat::PwgRaster(RasterType::Black1);

/// Margins of the printer, all different: top, bottom, left, right.
const MARGINS: [i32; 4] = [423, 1270, 635, 300];

/// A4 in dots at 300 dpi.
const A4: [i64; 2] = [2480, 3508];

/// Dots of [`BOX_INSET_MM`](stripsmith_app::reference_sheet::BOX_INSET_MM)
/// at 300 dpi.
const INSET: i64 = 59;

/// Half the widths of a border and of a box line, dots at 300 dpi.
const BORDER_REACH: i64 = 2;
const BOX_REACH: i64 = 1;

/// Returns a job of a label sheet with `grid` on A4, whose size differs
/// from the paper by `off` mm. Every label is covered by a black frame.
fn snapshot(output: &str, turned: bool, off: f64, grid: Value) -> PrintSnapshot {
    let mut media = json!({
        "type": "label_sheet", "width": 210.0 + off, "height": 297.0 + off,
        "resolution": 300, "output": output
    });
    for (key, value) in grid.as_object().unwrap() {
        media[key] = value.clone();
    }
    let media: Media = serde_json::from_value(media).unwrap();
    let mut sheet = media.as_label_sheet().unwrap().clone();
    if turned {
        sheet = sheet.turned();
    }
    let template: Template = serde_json::from_value(json!({
        "name": "Addresses",
        "media": Media::LabelSheet(sheet.clone()),
        "elements": [{
            "id": "label", "position": {"x": 0, "y": 0},
            "size": {
                "width": sheet.label_size(Axis::X), "height": sheet.label_size(Axis::Y)
            },
            "kind": {"type": "frame", "fill": true}
        }]
    }))
    .unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("sheet.json");
    std::fs::write(&path, serde_json::to_string(&template).unwrap()).unwrap();
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let id = ws.open(&path).unwrap();
    let labels = sheet.grid().labels() as usize;
    let rows = (1..=labels).map(|n| (n, Default::default())).collect();
    ws.print_snapshot(&id, rows).unwrap()
}

fn gap_grid() -> Value {
    json!({
        "columns": 2, "rows": 7, "gap": {"x": 2.5, "y": 1.3},
        "sheet_margins": {"left": 4.67, "right": 7.1, "top": 15.15, "bottom": 11}
    })
}

fn dense_grid() -> Value {
    json!({"columns": 3, "rows": 8})
}

fn print_labels(snapshot: &PrintSnapshot, uri: &str) -> stripsmith_app::PrintOutcome {
    let opts = PrintOptions {
        allow_tape_mismatch: true,
        ..PrintOptions::default()
    };
    snapshot
        .clone()
        .print(Some(uri), &opts)
        .unwrap_or_else(|e| panic!("{e}: {:?}", e.notes))
}

fn print_reference(snapshot: &PrintSnapshot, uri: &str) -> ReferenceSheetOutcome {
    snapshot
        .print_reference_sheet(Some(uri), true)
        .unwrap_or_else(|e| panic!("{e}: {:?}", e.notes))
}

/// Rectangle on the paper in dots at 300 dpi, from the top-left corner:
/// x0, y0, x1, y1.
type Rect = [i64; 4];

/// Returns the ink of the filled paths of the one-page PDF `doc`, clipped
/// by its rectangular clips. Glyphs are no paths here.
fn ink_boxes(doc: &[u8]) -> Vec<Rect> {
    let find = |from: usize, needle: &[u8]| {
        let at = doc[from..].windows(needle.len()).position(|w| w == needle);
        from + at.expect("PDF keyword")
    };
    let contents = {
        let at = find(0, b"/Contents ") + b"/Contents ".len();
        let end = find(at, b" ");
        std::str::from_utf8(&doc[at..end]).unwrap().to_owned()
    };
    let object = find(0, format!("\n{contents} 0 obj\n").as_bytes());
    let start = find(object, b"stream\n") + b"stream\n".len();
    let end = find(start, b"\nendstream");
    let data = miniz_oxide::inflate::decompress_to_vec_zlib(&doc[start..end]).unwrap();
    let text = String::from_utf8(data).unwrap();

    type Matrix = [f64; 6];
    let apply =
        |m: &Matrix, x: f64, y: f64| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let bounds = |points: &[(f64, f64)]| {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for (x, y) in points {
            b = [b[0].min(*x), b[1].min(*y), b[2].max(*x), b[3].max(*y)];
        }
        b
    };
    let common = |a: [f64; 4], b: [f64; 4]| {
        [
            a[0].max(b[0]),
            a[1].max(b[1]),
            a[2].min(b[2]),
            a[3].min(b[3]),
        ]
    };
    let mut state = ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [-1e6, -1e6, 1e6, 1e6]);
    let mut stack = Vec::new();
    let mut numbers: Vec<f64> = Vec::new();
    let mut points: Vec<(f64, f64)> = Vec::new();
    let mut boxes = Vec::new();
    for token in text.split_ascii_whitespace() {
        if let Ok(v) = token.parse() {
            numbers.push(v);
            continue;
        }
        let (m, clip) = &mut state;
        match token {
            "q" => stack.push(state),
            "Q" => state = stack.pop().unwrap(),
            "cm" => {
                let n: Matrix = numbers[..].try_into().unwrap();
                let (e, f) = apply(m, n[4], n[5]);
                let product = |i: usize, j: usize| n[i] * m[j] + n[i + 1] * m[j + 2];
                *m = [
                    product(0, 0),
                    product(0, 1),
                    product(2, 0),
                    product(2, 1),
                    e,
                    f,
                ];
            }
            "re" => {
                let [x, y, w, h] = numbers[..].try_into().unwrap();
                points.extend([apply(m, x, y), apply(m, x + w, y + h)]);
            }
            "m" | "l" => points.push(apply(m, numbers[0], numbers[1])),
            "W" => *clip = common(*clip, bounds(&points)),
            "f" => {
                let b = common(*clip, bounds(&points));
                let dots = |pt: f64| {
                    let dots = pt * 300.0 / 72.0;
                    assert!(
                        (dots - dots.round()).abs() < 0.05,
                        "ink off the dots: {dots}"
                    );
                    dots.round() as i64
                };
                let top = 297.0 / 25.4 * 72.0;
                // The paper has no whole number of dots; rows count from its top.
                let rect = [dots(b[0]), dots(top - b[3]), dots(b[2]), dots(top - b[1])];
                if rect[0] < rect[2] && rect[1] < rect[3] {
                    boxes.push(rect);
                }
                points.clear();
            }
            "n" => points.clear(),
            "h" | "g" => {}
            other => panic!("operator {other}"),
        }
        numbers.clear();
    }
    boxes
}

/// Returns the PWG raster of an A4 page with `boxes` in black.
fn raster_of(boxes: &[Rect]) -> Vec<u8> {
    let mut page = Bitmap::new(A4[0] as usize, A4[1] as usize);
    for &[x0, y0, x1, y1] in boxes {
        for y in y0.max(0)..y1.min(A4[1]) {
            for x in x0.max(0)..x1.min(A4[0]) {
                page.set(y as usize, x as usize, true);
            }
        }
    }
    let [top, bottom, left, right] = MARGINS.map(|m| m as u32);
    let media = JobMedia {
        name: "iso_a4_210x297mm".into(),
        width: 21000,
        height: 29700,
        margins: Margins {
            top,
            bottom,
            left,
            right,
        },
    };
    pwg::write(&[page], 300, RasterType::Black1, &media)
}

/// Returns the bytes of `doc` that set its page size: the raster header, or
/// the MediaBox.
fn page_size(doc: &[u8], format: DocumentFormat) -> Vec<u8> {
    match format {
        DocumentFormat::PwgRaster(_) => doc[..4 + pwg::HEADER_LEN].to_vec(),
        DocumentFormat::Pdf => {
            let at = doc.windows(9).position(|w| w == b"/MediaBox").unwrap();
            doc[at..]
                .iter()
                .copied()
                .take_while(|b| *b != b']')
                .collect()
        }
    }
}

/// Documents of the label job and the reference sheet of one template.
struct Pair {
    labels: Vec<u8>,
    reference: Vec<u8>,
}

/// Prints the labels and the reference sheet of `snapshot` on `fake` and
/// checks that the requests differ in the job name alone.
fn print_both(snapshot: &PrintSnapshot, fake: Fake, case: &str) -> Pair {
    let printer = fake.start();
    let uri = printer.uri().to_string();
    let labels = print_labels(snapshot, &uri);
    let reference = print_reference(snapshot, &uri);

    let label_job = labels.job.as_ref().unwrap().as_page().unwrap();
    let job = &reference.job;
    assert_eq!(job.content, PrintedPages::Pages { pages: 1 }, "{case}");
    assert_eq!(
        (&job.media, job.output, job.dpi, job.format),
        (
            &label_job.media,
            label_job.output,
            label_job.dpi,
            label_job.format
        ),
        "{case}"
    );

    let seen = printer.seen();
    for code in [op::VALIDATE_JOB, op::PRINT_JOB] {
        let sent: Vec<_> = seen.iter().filter(|s| s.msg.code == code).collect();
        let [a, b] = sent.as_slice() else {
            panic!("{case}: {} requests {code:#x}", sent.len());
        };
        assert_eq!(a.path, b.path);
        let groups = |s: &fake::responder::Seen| {
            let mut groups = s.msg.groups.clone();
            for g in &mut groups {
                g.attributes.retain(|x| x.name != "job-name");
            }
            groups
        };
        assert_eq!(groups(a), groups(b), "{case}");
        assert!(a.msg.group(group::JOB).is_some(), "{case}");
        let name = |s: &fake::responder::Seen| s.msg.first("job-name").unwrap().to_string();
        assert_eq!(
            (name(a), name(b)),
            ("Addresses".into(), "Addresses reference sheet".into())
        );
    }
    let docs: Vec<_> = seen
        .iter()
        .filter(|s| s.msg.code == op::PRINT_JOB)
        .map(|s| s.doc.clone())
        .collect();
    assert_eq!(
        page_size(&docs[0], job.format),
        page_size(&docs[1], job.format),
        "{case}"
    );

    // Equal warnings, up to the advice about scaling and the missing text.
    let notes = |notes: &[stripsmith_app::Note]| -> Vec<String> {
        notes
            .iter()
            .map(ToString::to_string)
            .map(|n| match n.split_once("labels may print scaled") {
                Some((start, _)) => start.to_owned(),
                None => n,
            })
            .filter(|n| !n.contains("Missing fonts"))
            .collect()
    };
    assert_eq!(notes(&labels.notes), notes(&reference.notes), "{case}");
    let [labels, reference] = docs.try_into().unwrap();
    Pair { labels, reference }
}

/// Checks the reference sheet `drawn` against the labels `labels` of the
/// same sheet, both as printed on the paper.
fn check_borders(sheet: &LabelSheetMedia, labels: &[Rect], drawn: &[Rect], case: &str) {
    assert_eq!(labels.len() as u64, sheet.grid().labels(), "{case}");
    let [top, bottom, left, right] =
        MARGINS.map(|m| (f64::from(m) / 2540.0 * 300.0).round() as i64);
    let printable = [left, top, A4[0] - right, A4[1] - bottom];
    for b in drawn {
        assert!(
            b[0] >= printable[0] - 1
                && b[1] >= printable[1] - 1
                && b[2] <= printable[2] + 1
                && b[3] <= printable[3] + 1,
            "{case}: {b:?} outside {printable:?}"
        );
    }
    // The axes of the paper: a landscape design lies turned on it.
    let landscape = sheet.paper.is_landscape();
    for (i, axis) in [(0, Axis::X), (1, Axis::Y)] {
        let axis = match (landscape, axis) {
            (false, axis) => axis,
            (true, Axis::X) => Axis::Y,
            (true, Axis::Y) => Axis::X,
        };
        let other = 1 - i;
        let reaches = |b: &Rect| {
            (b[other] - printable[other]).abs() <= 1
                && (b[other + 2] - printable[other + 2]).abs() <= 1
        };
        // A border runs from margin to margin, centred on its position.
        let lines: BTreeSet<i64> = drawn
            .iter()
            .filter(|b| reaches(b))
            .map(|b| {
                assert_eq!(b[i + 2] - b[i], 2 * BORDER_REACH, "{case}: {b:?}");
                b[i] + BORDER_REACH
            })
            .collect();
        let edges: BTreeSet<i64> = labels.iter().flat_map(|l| [l[i], l[i + 2]]).collect();
        let visible =
            |at: i64| at > printable[i] + BORDER_REACH && at < printable[i + 2] - BORDER_REACH;
        let count = i64::from(sheet.grid().count(axis).get());
        if sheet.gap.get(axis) > 0.0 {
            let expected: BTreeSet<i64> = edges.iter().copied().filter(|e| visible(*e)).collect();
            let shown: BTreeSet<i64> = lines.iter().copied().filter(|e| visible(*e)).collect();
            assert_eq!(shown, expected, "{case}");
            assert!(shown.len() as i64 >= 2 * count - 2, "{case}");
        } else {
            // Neighbours share a line, on an edge of one of them; a label
            // is up to one dot shorter than its cell.
            assert!(lines.is_subset(&edges), "{case}: {lines:?} {edges:?}");
            assert_eq!(lines.len() as i64, count - 1, "{case}");
            for edge in edges.iter().filter(|e| visible(**e)) {
                let near = lines.iter().any(|l| (l - edge).abs() <= 1);
                assert!(near, "{case}: no line at {edge}");
            }
        }
        // The box lines lie 5 mm inside the edges.
        for label in labels {
            for at in [label[i] + INSET, label[i + 2] - INSET] {
                if !visible(at) {
                    continue;
                }
                let found = drawn.iter().any(|b| {
                    !reaches(b)
                        && b[i + 2] - b[i] == 2 * BOX_REACH
                        && b[i] + BOX_REACH == at
                        && b[other] >= label[other]
                        && b[other + 2] <= label[other + 2]
                });
                assert!(found, "{case}: no box line at {at}");
            }
        }
    }
}

/// The reference sheet prints like the labels it stands for: the requests
/// of both jobs are equal, and the borders lie on the label edges, in both
/// document formats and orientations, on paper of the same size and 0.4 mm
/// off, with and without scaling control.
#[test]
fn matches_label_job() {
    const LISTED: &[&str] = &["auto", "none"];
    const MISSING: &[&str] = &["auto"];
    for (name, grid) in [("gap", gap_grid()), ("no gap", dense_grid())] {
        for (turned, off, scaling) in [
            (false, 0.0, LISTED),
            (true, 0.0, MISSING),
            (false, 0.4, MISSING),
            (true, -0.4, LISTED),
        ] {
            let case = format!("{name}, turned {turned}, {off} mm, {scaling:?}");
            let fake = |format: DocumentFormat| Fake {
                format: format.mime_type(),
                scaling,
                margins: MARGINS,
                ..Fake::default()
            };
            let vector = snapshot("vector", turned, off, grid.clone());
            let pdf = print_both(&vector, fake(DocumentFormat::Pdf), &case);
            let (labels, drawn) = (ink_boxes(&pdf.labels), ink_boxes(&pdf.reference));
            let sheet = vector.template.media.as_label_sheet().unwrap();
            check_borders(sheet, &labels, &drawn, &case);

            // The raster documents hold the same ink, dot by dot.
            let raster = snapshot("raster", turned, off, grid.clone());
            let pwg = print_both(&raster, fake(PWG_BLACK), &case);
            assert!(pwg.labels == raster_of(&labels), "{case}: labels");
            assert!(pwg.reference == raster_of(&drawn), "{case}: reference");
        }
    }
}

/// `ippeveprinter` takes both jobs, with the same page.
#[test]
fn prints_on_ippeveprinter() {
    for (output, format) in [("vector", DocumentFormat::Pdf), ("raster", PWG_BLACK)] {
        let snapshot = snapshot(output, output == "raster", 0.0, gap_grid());
        let mut docs = Vec::new();
        for reference in [false, true] {
            let Some(eve) = EvePrinter::start(&format!("reference-{output}-{reference}")) else {
                return;
            };
            let job = if reference {
                print_reference(&snapshot, &eve.uri()).job
            } else {
                let out = print_labels(&snapshot, &eve.uri());
                out.job.unwrap().as_page().unwrap().clone()
            };
            assert!(job.is_completed(), "{job:?}\n{}", eve.log());
            assert_eq!(
                (job.content.pages(), job.format, job.output),
                (
                    1,
                    format,
                    if output == "vector" {
                        PageOutput::Vector
                    } else {
                        PageOutput::Raster
                    }
                )
            );
            let spooled = eve.documents();
            assert_eq!(spooled.len(), 1, "{spooled:?}");
            docs.push(std::fs::read(&spooled[0]).unwrap());
        }
        assert_eq!(page_size(&docs[0], format), page_size(&docs[1], format));
    }
}

/// The warning about scaling names the sheet in hand, not another print of
/// it, and missing values of required fields do not matter.
#[test]
fn warns_about_scaling_and_ignores_rows() {
    let printer = Fake {
        scaling: &["auto"],
        ..Fake::default()
    }
    .start();
    let mut snapshot = snapshot("vector", false, 0.0, dense_grid());
    snapshot.template.fields =
        vec![serde_json::from_value(json!({"name": "name", "when_missing": "required"})).unwrap()];
    let out = snapshot
        .print_reference_sheet(Some(&printer.uri().to_string()), false)
        .unwrap();
    let notes: Vec<String> = out.notes.iter().map(ToString::to_string).collect();
    assert!(
        notes[1].starts_with("[printer warning]: Missing scaling control on printer `")
            && notes[1].ends_with(
                "`: labels may print scaled like reference sheet, compare it with label sheet first"
            ),
        "{notes:?}"
    );
    assert_eq!(
        notes[2..],
        ["[render warning]: Missing fonts: reference sheet without label numbers and notes"]
    );
}

fn refusal(snapshot: &PrintSnapshot, uri: &str) -> Failure {
    snapshot
        .print_reference_sheet(Some(uri), false)
        .unwrap_err()
}

/// Other media refuse before the printer is contacted; paper the printer
/// does not hold needs the override, as for labels.
#[test]
fn refuses_other_media_and_unloaded_paper() {
    let printer = Fake::default().start();
    let uri = printer.uri().to_string();
    let mut page = snapshot("vector", false, 0.0, dense_grid());
    let sheet = page.template.media.as_label_sheet().unwrap().clone();
    page.template.media = Media::Page(sheet.to_page());
    assert_eq!(
        refusal(&page, &uri).to_string(),
        "[print error]: Unsupported page media for reference sheet, expected label_sheet media"
    );
    assert!(printer.ops().is_empty());

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("x.bin");
    let file = PrinterUri::File { path: path.clone() }.to_string();
    let labels = snapshot("vector", false, 0.0, dense_grid());
    let e = refusal(&labels, &file).to_string();
    assert!(e.contains("reference sheet"), "{e}");
    assert!(!path.exists());

    let Some(eve) = EvePrinter::start("reference-refuse") else {
        return;
    };
    let e = refusal(&labels, &eve.uri());
    assert!(e.is_overridable(), "{e}");
    let job = print_reference(&labels, &eve.uri()).job;
    assert!(job.is_completed(), "{job:?}");
}
