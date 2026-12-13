//! Golden byte streams of whole jobs. Each `.bin` has an annotated `.txt`
//! listing beside it for review. Regenerate with `UPDATE_GOLDEN=1`.

use std::fmt::Write as _;
use std::path::PathBuf;

use stripsmith_model::{
    Bitmap, DeviceProfile, MaterialType, RasterProtocol, TapeFamily, device_profile, pt_p750w,
};
use stripsmith_printer::brother::annotate::annotate;
use stripsmith_printer::brother::job::finish_lines;
use stripsmith_printer::brother::packbits;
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

fn listing(bytes: &[u8], protocol: &RasterProtocol) -> String {
    let mut out = String::new();
    for item in annotate(bytes, protocol) {
        write!(out, "{:06X} {}", item.range.start, item.text).unwrap();
        if let Some(pins) = item.pins {
            write!(out, "\n       {pins}").unwrap();
        }
        out.push('\n');
    }
    out
}

fn check_golden(name: &str, bytes: &[u8]) {
    check_golden_for(name, bytes, &pt_p750w());
}

fn check_golden_for(name: &str, bytes: &[u8], profile: &DeviceProfile) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let bin = dir.join(format!("{name}.bin"));
    let txt = dir.join(format!("{name}.txt"));
    let text = listing(bytes, &profile.protocol);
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
        media: Some(MaterialType::Laminated),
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
        media: Some(MaterialType::HeatShrink),
        ..JobOptions::new(17.7)
    };
    let bytes = run(&[b], (2.0, 2.0), &o);
    let text = listing(&bytes, &pt_p750w().protocol);
    assert!(text.contains("media type 11h"), "{text}");
    assert!(text.contains("width 18 mm"), "{text}");
    check_golden("heat_shrink_17_7", &bytes);
}

// ------------------------------------------------------------ other families
//
// Jobs for one model of each other family, checked command by command
// against the print data overview of the family's raster reference (job
// start, control codes in order, `ESC i z` bytes, raster lines of the
// model's length, print commands), then kept as golden streams.

/// One page of a parsed job.
#[derive(Debug, Default)]
struct Page {
    /// `ESC i z` n1..n10.
    info: [u8; 10],
    various: u8,
    cut_every: Option<u8>,
    advanced: u8,
    margin: u16,
    /// `M` parameter, if sent.
    compression: Option<u8>,
    /// Raster lines expanded to the model's line length.
    lines: Vec<Vec<u8>>,
    /// `FF` (0Ch) or `Control-Z` (1Ah).
    end: u8,
}

/// Parses a job in the order of the print data overview (PT-P750W
/// reference p. 5–6, PT-H500 reference p. 5–6, PT-P900 reference p. 5–6,
/// PT-E310BT reference p. 5–6) and fails on anything else: `invalidate`
/// NUL bytes, `ESC @`, then per page `ESC i a 01`, `ESC i z`, `ESC i M`,
/// optional `ESC i A`, `ESC i K`, `ESC i d`, optional `M`, the raster
/// lines (`Z` or the model's raster command) and `FF` or `Control-Z`.
fn parse_job(bytes: &[u8], profile: &DeviceProfile) -> Vec<Page> {
    let proto = &profile.protocol;
    let n = proto.invalidate_bytes as usize;
    assert!(bytes[..n].iter().all(|&b| b == 0), "invalidate");
    assert_eq!(&bytes[n..n + 3], &[0x1B, 0x40, 0x1B], "ESC @ then a page");
    let mut i = n + 2;
    let mut take = |len: usize| {
        let s = &bytes[i..i + len];
        i += len;
        s
    };
    let mut pages = Vec::new();
    loop {
        let mut p = Page::default();
        assert_eq!(take(4), [0x1B, 0x69, 0x61, 0x01], "ESC i a raster");
        assert_eq!(take(3), [0x1B, 0x69, 0x7A], "ESC i z");
        p.info.copy_from_slice(take(10));
        assert_eq!(take(3), [0x1B, 0x69, 0x4D], "ESC i M");
        p.various = take(1)[0];
        let mut next = take(3);
        if next == [0x1B, 0x69, 0x41] {
            p.cut_every = Some(take(1)[0]);
            next = take(3);
        }
        assert_eq!(next, [0x1B, 0x69, 0x4B], "ESC i K");
        p.advanced = take(1)[0];
        assert_eq!(take(3), [0x1B, 0x69, 0x64], "ESC i d");
        let m = take(2);
        p.margin = u16::from_le_bytes([m[0], m[1]]);
        let line_bytes = proto.line_bytes as usize;
        loop {
            match take(1)[0] {
                0x4D if p.compression.is_none() && p.lines.is_empty() => {
                    p.compression = Some(take(1)[0]);
                }
                0x5A => {
                    assert_eq!(p.compression, Some(2), "Z only in TIFF mode");
                    p.lines.push(vec![0; line_bytes]);
                }
                c if c == proto.raster_command.byte() => {
                    let k = take(2);
                    let k = usize::from(u16::from_le_bytes([k[0], k[1]]));
                    let data = take(k);
                    let line = if p.compression == Some(2) {
                        assert!(k <= line_bytes + 1, "compressed line of {k} bytes");
                        packbits::decode(data).unwrap()
                    } else {
                        data.to_vec()
                    };
                    assert_eq!(line.len(), line_bytes, "raster line length");
                    p.lines.push(line);
                }
                end @ (0x0C | 0x1A) => {
                    p.end = end;
                    break;
                }
                other => panic!("[test error]: Unexpected byte {other:02X}h"),
            }
        }
        let count = u32::from_le_bytes([p.info[4], p.info[5], p.info[6], p.info[7]]);
        assert_eq!(count as usize, p.lines.len(), "ESC i z raster count");
        let last = p.end == 0x1A;
        pages.push(p);
        if last {
            break;
        }
    }
    assert_eq!(i, bytes.len(), "bytes after Control-Z");
    pages
}

/// Returns `ESC i z` n1..n10 of a page on tape `width` with `lines` lines.
fn info(n1: u8, n2: u8, width: u8, lines: usize, n9: u8) -> [u8; 10] {
    let l = (lines as u32).to_le_bytes();
    [n1, n2, width, 0, l[0], l[1], l[2], l[3], n9, 0]
}

/// Builds a label of `len_mm` with 2 mm margins on the printable pins of
/// `width_mm` tape of `profile`, at normal resolution: a frame, a diagonal
/// and `number` bars.
fn family_label(profile: &DeviceProfile, width_mm: f64, len_mm: f64, number: usize) -> Bitmap {
    let tape = profile.tape_geometry(TapeFamily::Tape, width_mm).unwrap();
    let (p0, p1) = (
        tape.pin_offset as usize,
        (tape.pin_offset + tape.pin_count) as usize,
    );
    let dots = |mm: f64| (mm * f64::from(profile.dpi_x) / 25.4).round() as usize;
    let len = dots(len_mm);
    let (x0, x1) = (dots(2.0), len - dots(2.0));
    let mut b = Bitmap::new(profile.head_pins as usize, len);
    let mid = (p0 + p1) / 2;
    for l in x0..x1 {
        for p in p0..p1 {
            let frame = l < x0 + 2 || l + 2 >= x1 || p < p0 + 2 || p + 2 >= p1;
            let diagonal = p == p0 + (l - x0) * (p1 - p0 - 1) / (x1 - x0 - 1);
            let bar = (0..number).any(|i| {
                let s = x0 + dots(1.0) + i * dots(1.5);
                (s..s + dots(0.5)).contains(&l) && (mid - 4..mid + 4).contains(&p)
            });
            if frame || diagonal || bar {
                b.set(l, p, true);
            }
        }
    }
    b
}

/// Prints `labels` on `profile` and returns the bytes and the warnings.
fn run_on(profile: &DeviceProfile, labels: &[Bitmap], opts: &JobOptions) -> (Vec<u8>, Vec<String>) {
    let mem = MemoryTransport::new();
    let mut printer = BrotherPt::with_parts(Box::new(mem.clone()), profile.clone(), None);
    let labels: Vec<Label<'_>> = labels
        .iter()
        .map(|b| Label::with_margins_mm(b, profile.dpi_x, 2.0, 2.0))
        .collect();
    let report = printer.print(&labels, opts).unwrap();
    assert_eq!(report.pages, labels.len());
    let bytes = mem.take();
    assert_eq!(report.bytes_sent, bytes.len());
    (bytes, report.warnings)
}

fn laminated(width_mm: f64, chain: bool, cut: CutMode) -> JobOptions {
    JobOptions {
        chain,
        cut,
        media: Some(MaterialType::Laminated),
        ..JobOptions::new(width_mm)
    }
}

fn profile(id: &str) -> DeviceProfile {
    device_profile(id).unwrap()
}

/// Checks that the ink of every line lies on the tape's printable pins and
/// that the first content line places the frame's first pin at the row's
/// pin offset.
fn assert_pins(profile: &DeviceProfile, width_mm: f64, page: &Page) {
    let tape = profile.tape_geometry(TapeFamily::Tape, width_mm).unwrap();
    let (first, last) = (tape.pin_offset, tape.pin_offset + tape.pin_count);
    let set = |line: &[u8], p: u32| line[p as usize / 8] & (0x80 >> (p % 8)) != 0;
    for line in &page.lines {
        for p in 0..profile.head_pins {
            if set(line, p) {
                assert!(
                    (first..last).contains(&p),
                    "pin {p} outside {first}..{last}"
                );
            }
        }
    }
    let frame = page
        .lines
        .iter()
        .find(|l| l.iter().any(|&b| b != 0))
        .unwrap();
    assert!(set(frame, first) && set(frame, last - 1) && !set(frame, first - 1));
}

/// PT-P950NW (PT-P900 reference): 200 invalidate bytes (p. 5), 70-byte
/// lines (p. 40), media type 00h for laminated tape and n9 = 2 for the
/// only page (p. 33–34), `ESC i A` (p. 37), margin 2 mm = 28 dots at
/// 360 dpi (p. 37).
#[test]
fn p950nw_single_label() {
    let p = profile("brother-pt-p950nw");
    let b = family_label(&p, 12.0, 10.0, 1);
    let (bytes, warnings) = run_on(&p, &[b], &laminated(12.0, false, CutMode::FullCut));
    assert_eq!(
        warnings,
        ["Unverified print position across tape on Brother PT-P950NW: may be shifted 1.1 mm"]
    );
    let pages = parse_job(&bytes, &p);
    assert_eq!(pages.len(), 1);
    let pg = &pages[0];
    // 10 mm at 360 dpi = 142 lines, less 2 x 28 lines of feed.
    assert_eq!(pg.info, info(0x86, 0x00, 12, 86, 2));
    assert_eq!(
        (pg.various, pg.cut_every, pg.advanced, pg.margin),
        (0x40, Some(1), 0x08, 28)
    );
    assert_eq!((pg.compression, pg.end), (Some(2), 0x1A));
    assert_pins(&p, 12.0, pg);
    check_golden_for("p950nw_single", &bytes, &p);
}

/// PT-P950NW, two chained labels with half cut: n9 0 then 2, half cut
/// without auto cut and `ESC i A` (PT-P900 reference p. 36).
#[test]
fn p950nw_two_half_cut_chain() {
    let p = profile("brother-pt-p950nw");
    let labels: Vec<_> = (1..=2).map(|n| family_label(&p, 24.0, 10.0, n)).collect();
    let (bytes, _) = run_on(&p, &labels, &laminated(24.0, true, CutMode::HalfCut));
    let pages = parse_job(&bytes, &p);
    assert_eq!(pages.len(), 2);
    for (pg, (n9, end)) in pages.iter().zip([(0, 0x0C), (2, 0x1A)]) {
        assert_eq!(pg.info, info(0x86, 0x00, 24, 86, n9));
        assert_eq!(
            (pg.various, pg.cut_every, pg.advanced, pg.margin, pg.end),
            (0x00, None, 0x04, 28, end)
        );
        assert_pins(&p, 24.0, pg);
    }
    check_golden_for("p950nw_two_half_cut_chain", &bytes, &p);
}

/// PT-P950NW finish page: 27 mm minimum feed plus the overrun at 360 dpi,
/// n9 = 2, auto cut with `ESC i A 1`, chain printing.
#[test]
fn p950nw_finish() {
    let p = profile("brother-pt-p950nw");
    let mem = MemoryTransport::new();
    let mut printer = BrotherPt::with_parts(Box::new(mem.clone()), p.clone(), None);
    printer.finish(&JobOptions::new(36.0)).unwrap();
    let bytes = mem.take();
    let pages = parse_job(&bytes, &p);
    assert_eq!(finish_lines(&p), 436);
    assert_eq!(pages[0].info, info(0x84, 0x00, 36, 436, 2));
    assert_eq!(
        (
            pages[0].various,
            pages[0].cut_every,
            pages[0].advanced,
            pages[0].margin
        ),
        (0x40, Some(1), 0x00, 14)
    );
    check_golden_for("p950nw_finish", &bytes, &p);
}

/// PT-H500 (PT-H500 reference): 100 invalidate bytes (p. 5), media type
/// 01h, n9 0/1 only (p. 32), no `ESC i A` (p. 33 has none), raster
/// command `g` (p. 37).
#[test]
fn h500_single_label() {
    let p = profile("brother-pt-h500");
    let b = family_label(&p, 12.0, 20.0, 1);
    let (bytes, warnings) = run_on(&p, &[b], &laminated(12.0, false, CutMode::FullCut));
    assert!(warnings.is_empty(), "{warnings:?}");
    let pages = parse_job(&bytes, &p);
    let pg = &pages[0];
    // 20 mm at 180 dpi = 142 lines, less 2 x 14 lines of feed.
    assert_eq!(pg.info, info(0x86, 0x01, 12, 114, 0));
    assert_eq!(
        (pg.various, pg.cut_every, pg.advanced, pg.margin),
        (0x40, None, 0x08, 14)
    );
    assert_eq!((pg.compression, pg.end), (Some(2), 0x1A));
    assert!(bytes.contains(&0x67) && !listing(&bytes, &p.protocol).contains("(G)"));
    assert_pins(&p, 12.0, pg);
    check_golden_for("h500_single", &bytes, &p);
}

/// PT-H500 has no half cut (reference p. 33: bits 0–2 not used); two
/// chained labels with full cuts: auto cut without `ESC i A`, n9 0 then 1.
#[test]
fn h500_two_full_cut_chain() {
    let p = profile("brother-pt-h500");
    let labels: Vec<_> = (1..=2).map(|n| family_label(&p, 12.0, 20.0, n)).collect();
    let mem = MemoryTransport::new();
    let mut printer = BrotherPt::with_parts(Box::new(mem), p.clone(), None);
    let ls: Vec<_> = labels.iter().map(|b| Label::new(b, 180)).collect();
    let err = printer
        .print(&ls, &laminated(12.0, true, CutMode::HalfCut))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[job error]: Cannot half cut on Brother PT-H500"
    );

    let (bytes, _) = run_on(&p, &labels, &laminated(12.0, true, CutMode::FullCut));
    let pages = parse_job(&bytes, &p);
    for (pg, (n9, end)) in pages.iter().zip([(0, 0x0C), (1, 0x1A)]) {
        assert_eq!(pg.info, info(0x86, 0x01, 12, 114, n9));
        assert_eq!(
            (pg.various, pg.cut_every, pg.advanced, pg.end),
            (0x40, None, 0x00, end)
        );
    }
    check_golden_for("h500_two_full_cut_chain", &bytes, &p);
}

/// PT-E560BT (PT-E310BT reference): 200 invalidate bytes (p. 5), media
/// type 00h, n9 = 2 for the only page (p. 37), `ESC i A` (p. 38).
#[test]
fn e560bt_single_label() {
    let p = profile("brother-pt-e560bt");
    let b = family_label(&p, 12.0, 20.0, 1);
    let (bytes, warnings) = run_on(&p, &[b], &laminated(12.0, false, CutMode::FullCut));
    assert!(warnings.is_empty(), "{warnings:?}");
    let pages = parse_job(&bytes, &p);
    let pg = &pages[0];
    assert_eq!(pg.info, info(0x86, 0x00, 12, 114, 2));
    assert_eq!(
        (pg.various, pg.cut_every, pg.advanced, pg.margin),
        (0x40, Some(1), 0x08, 14)
    );
    assert_eq!((pg.compression, pg.end), (Some(2), 0x1A));
    assert_pins(&p, 12.0, pg);
    check_golden_for("e560bt_single", &bytes, &p);
}

/// PT-E560BT, two chained labels with half cut (reference p. 39).
#[test]
fn e560bt_two_half_cut_chain() {
    let p = profile("brother-pt-e560bt");
    let labels: Vec<_> = (1..=2).map(|n| family_label(&p, 12.0, 20.0, n)).collect();
    let (bytes, _) = run_on(&p, &labels, &laminated(12.0, true, CutMode::HalfCut));
    let pages = parse_job(&bytes, &p);
    for (pg, (n9, end)) in pages.iter().zip([(0, 0x0C), (2, 0x1A)]) {
        assert_eq!(pg.info, info(0x86, 0x00, 12, 114, n9));
        assert_eq!(
            (pg.various, pg.cut_every, pg.advanced, pg.margin, pg.end),
            (0x00, None, 0x04, 14, end)
        );
    }
    check_golden_for("e560bt_two_half_cut_chain", &bytes, &p);
}

/// PT-E560BT in high resolution: media type 09h (reference p. 37),
/// `ESC i K` bit 6 (p. 39), margin 28 dots at 360 dpi, every line doubled.
/// Laminated tape only; without a confirmed media the code still goes out,
/// without the KIND flag.
#[test]
fn e560bt_high_res() {
    let p = profile("brother-pt-e560bt");
    let b = family_label(&p, 12.0, 20.0, 1);
    let opts = JobOptions {
        high_res: true,
        ..laminated(12.0, false, CutMode::FullCut)
    };
    let (bytes, _) = run_on(&p, std::slice::from_ref(&b), &opts);
    let pages = parse_job(&bytes, &p);
    let pg = &pages[0];
    assert_eq!(pg.info, info(0x86, 0x09, 12, 228, 2));
    assert_eq!(
        (pg.various, pg.cut_every, pg.advanced, pg.margin),
        (0x40, Some(1), 0x48, 28)
    );
    assert!(pg.lines.chunks(2).all(|pair| pair[0] == pair[1]));
    check_golden_for("e560bt_high_res", &bytes, &p);

    let (bytes, _) = run_on(
        &p,
        std::slice::from_ref(&b),
        &JobOptions {
            media: None,
            ..opts.clone()
        },
    );
    assert_eq!(parse_job(&bytes, &p)[0].info, info(0x84, 0x09, 12, 228, 2));

    let mem = MemoryTransport::new();
    let mut printer = BrotherPt::with_parts(Box::new(mem), p.clone(), None);
    let non_laminated = JobOptions {
        media: Some(MaterialType::NonLaminated),
        ..opts
    };
    assert_eq!(
        printer
            .print(&[Label::new(&b, 180)], &non_laminated)
            .unwrap_err()
            .to_string(),
        "[job error]: Unsupported high resolution on non-laminated tape: laminated tape only"
    );
}
