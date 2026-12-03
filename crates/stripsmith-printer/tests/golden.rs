//! Golden byte streams of whole jobs. Each `.bin` has an annotated `.txt`
//! listing beside it for review. Regenerate with `UPDATE_GOLDEN=1`.

use std::fmt::Write as _;
use std::path::PathBuf;

use stripsmith_model::{Bitmap, MediaKind, pt_p750w};
use stripsmith_printer::brother::annotate::annotate;
use stripsmith_printer::{BrotherPt, CutMode, JobOptions, Label, MemoryTransport, Printer};

/// Builds a 12 mm label (printable pins 29..99) of `len_mm` with margins:
/// a frame around the content area, a diagonal, and `number` bars.
fn label_bitmap(len_mm: f64, leading_mm: f64, trailing_mm: f64, number: usize) -> Bitmap {
    pattern((29, 99), len_mm, leading_mm, trailing_mm, number)
}

/// Builds the label pattern of [`label_bitmap`] on printable pins `p0..p1`.
fn pattern(
    (p0, p1): (usize, usize),
    len_mm: f64,
    leading_mm: f64,
    trailing_mm: f64,
    number: usize,
) -> Bitmap {
    let dots = |mm: f64| (mm * 180.0 / 25.4).round() as usize;
    let len = dots(len_mm);
    let (x0, x1) = (dots(leading_mm), len - dots(trailing_mm));
    let mut b = Bitmap::new(128, len);
    for l in x0..x1 {
        for p in p0..p1 {
            let frame = l < x0 + 2 || l + 2 >= x1 || p < p0 + 2 || p + 2 >= p1;
            let diagonal = p == p0 + (l - x0) * (p1 - p0 - 1) / (x1 - x0 - 1);
            let bar = (0..number).any(|i| {
                let s = x0 + 20 + i * 10;
                (s..s + 4).contains(&l) && (55..73).contains(&p)
            });
            if frame || diagonal || bar {
                b.set(l, p, true);
            }
        }
    }
    b
}

fn listing(bytes: &[u8]) -> String {
    let mut out = String::new();
    for item in annotate(bytes) {
        write!(out, "{:06X} {}", item.range.start, item.text).unwrap();
        if let Some(pins) = item.pins {
            write!(out, "\n       {pins}").unwrap();
        }
        out.push('\n');
    }
    out
}

fn check_golden(name: &str, bytes: &[u8]) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let bin = dir.join(format!("{name}.bin"));
    let txt = dir.join(format!("{name}.txt"));
    let text = listing(bytes);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&bin, bytes).unwrap();
        std::fs::write(&txt, &text).unwrap();
        return;
    }
    let want = std::fs::read(&bin).unwrap_or_else(|e| {
        panic!(
            "[test error]: Cannot read {}: {e}; run with UPDATE_GOLDEN=1",
            bin.display()
        )
    });
    if let Some(i) = (0..want.len().max(bytes.len())).find(|&i| want.get(i) != bytes.get(i)) {
        panic!(
            "[test error]: Golden mismatch in {name} at offset {i:#X} (expected {} bytes, got {}); see {}",
            want.len(),
            bytes.len(),
            txt.display()
        );
    }
    assert_eq!(std::fs::read_to_string(&txt).unwrap(), text, "{name}.txt");
}

fn run(labels: &[Bitmap], margins: (f64, f64), opts: &JobOptions) -> Vec<u8> {
    let mem = MemoryTransport::new();
    let mut printer = BrotherPt::with_parts(Box::new(mem.clone()), pt_p750w(), None);
    let labels: Vec<Label<'_>> = labels
        .iter()
        .map(|b| Label::with_margins_mm(b, 180, margins.0, margins.1))
        .collect();
    let report = printer.print(&labels, opts).unwrap();
    assert_eq!(report.pages, labels.len());
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let bytes = mem.take();
    assert_eq!(report.bytes_sent, bytes.len());
    bytes
}

fn opts(chain: bool, half_cut: bool) -> JobOptions {
    JobOptions {
        chain,
        cut: if half_cut {
            CutMode::HalfCut
        } else {
            CutMode::FullCut
        },
        media: Some(MediaKind::Laminated),
        ..JobOptions::new(12.0)
    }
}

#[test]
fn single_label_with_chain() {
    let b = label_bitmap(25.0, 2.0, 2.0, 1);
    check_golden("single_chain", &run(&[b], (2.0, 2.0), &opts(true, false)));
}

#[test]
fn three_labels_half_cut_chain() {
    let labels: Vec<_> = (1..=3).map(|n| label_bitmap(20.0, 2.0, 2.0, n)).collect();
    check_golden(
        "three_half_cut_chain",
        &run(&labels, (2.0, 2.0), &opts(true, true)),
    );
}

/// Half-cut strip that ends with feed and cut (`stripsmith auto`): the last
/// page has no chain printing, auto cut with `ESC i A 1` and no half cut.
#[test]
fn three_labels_half_cut_feed_and_cut() {
    let labels: Vec<_> = (1..=3).map(|n| label_bitmap(20.0, 2.0, 2.0, n)).collect();
    let o = JobOptions {
        feed_and_cut: true,
        ..opts(true, true)
    };
    check_golden("three_half_cut_feed_and_cut", &run(&labels, (2.0, 2.0), &o));
}

#[test]
fn three_labels_without_chain() {
    let labels: Vec<_> = (1..=3).map(|n| label_bitmap(20.0, 2.0, 2.0, n)).collect();
    check_golden(
        "three_no_chain",
        &run(&labels, (2.0, 2.0), &opts(false, false)),
    );
}

#[test]
fn asymmetric_margins() {
    let b = label_bitmap(25.0, 3.0, 6.0, 2);
    check_golden(
        "asymmetric_margins",
        &run(&[b], (3.0, 6.0), &opts(true, false)),
    );
}

#[test]
fn finish() {
    let mem = MemoryTransport::new();
    let mut printer = BrotherPt::with_parts(Box::new(mem.clone()), pt_p750w(), None);
    // Chain and half cut are overridden; no media type, as in the verified
    // finish run of the plan's print experiments.
    let o = JobOptions {
        media: None,
        ..opts(true, true)
    };
    let report = printer.finish(&o).unwrap();
    assert_eq!(report.pages, 1);
    check_golden("finish", &mem.take());
}

/// HS 2:1 17.7 mm tube (HSe-241): printable pins 11..117 (p. 21), media
/// type 11h with the KIND flag, width code 18 (plan.md "Cassette detection
/// over SNMP"), full cut.
#[test]
fn heat_shrink_17_7() {
    let b = pattern((11, 117), 30.0, 2.0, 2.0, 1);
    let o = JobOptions {
        chain: false,
        cut: CutMode::FullCut,
        media: Some(MediaKind::HeatShrink),
        ..JobOptions::new(17.7)
    };
    let bytes = run(&[b], (2.0, 2.0), &o);
    let text = listing(&bytes);
    assert!(text.contains("media type 11h"), "{text}");
    assert!(text.contains("width 18 mm"), "{text}");
    check_golden("heat_shrink_17_7", &bytes);
}
