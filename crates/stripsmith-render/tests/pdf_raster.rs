//! Compares vector PDF pages with the smooth raster of the same scene:
//! `pdftoppm` renders each PDF at the design resolution, and the result
//! must match the raster placed on the sheet as the page job places it.
//! Skipped when `pdftoppm` is missing.

use std::path::{Path, PathBuf};
use std::process::Command;

use image::{Rgba, RgbaImage};
use serde_json::{Map, Value, json};
use stripsmith_model::{Bitmap, Media, Orientation, Template};
use stripsmith_render::pdf::{self, Paper};
use stripsmith_render::raster::INK_THRESHOLD;
use stripsmith_render::{
    FillFromStart, LabelGeometry, MemoryResources, RasterMode, RasterScale, Rasterizer,
    RenderIssueCode, RenderTarget, Renderer, RendererOptions, Scene, SheetLayout, encode_png,
};

const PDFTOPPM: &str = "/usr/bin/pdftoppm";

/// Ink difference (0 to 255) above which a pixel counts as differing.
/// Poppler snaps thin strokes and rectangle edges to whole pixels and
/// includes the far edge of rectangular clips, so edge pixels may still
/// differ fully; [`MAX_DIFF_SHARE`] bounds those.
const PIXEL_TOLERANCE: u8 = 96;

/// Largest share of differing pixels among the inked ones.
const MAX_DIFF_SHARE: f64 = 0.02;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn resources() -> MemoryResources {
    let mut r = MemoryResources::default();
    for name in ["DejaVuSans.ttf", "DejaVuSans-Bold.ttf"] {
        let data = std::fs::read(fixtures().join("fonts").join(name)).unwrap();
        r.fonts.insert(name.to_owned(), data);
    }
    for name in ["logo.svg", "arrow.svg"] {
        let data = std::fs::read(fixtures().join("assets").join(name)).unwrap();
        r.assets.insert(format!("assets/{name}"), data);
    }
    let gradient = RgbaImage::from_fn(64, 64, |x, y| {
        let (dx, dy) = (f64::from(x) - 32.0, f64::from(y) - 32.0);
        let v = ((dx * dx + dy * dy).sqrt() / 45.0).min(1.0) * 255.0;
        let a = if x > 52 && y < 12 { 0 } else { 255 };
        Rgba([v as u8, v as u8, v as u8, a])
    });
    r.assets.insert(
        "assets/gradient.png".to_owned(),
        encode_png(&gradient).unwrap(),
    );
    r
}

fn text(id: &str, x: f64, y: f64, w: f64, h: f64, content: &str, extra: Value) -> Value {
    let mut kind = json!({"type": "text", "content": content, "size": {"mode": "fit_box", "max": 72},
        "align": {"horizontal": "center", "vertical": "center"}});
    for (k, v) in extra.as_object().unwrap() {
        kind[k] = v.clone();
    }
    json!({"id": id, "position": {"x": x, "y": y}, "size": {"width": w, "height": h}, "kind": kind})
}

fn element(id: &str, x: f64, y: f64, w: f64, h: f64, kind: Value) -> Value {
    json!({"id": id, "position": {"x": x, "y": y}, "size": {"width": w, "height": h}, "kind": kind})
}

/// Returns every element kind a page draws, in a 90 × 120 mm area.
fn elements() -> Vec<Value> {
    vec![
        text("regular", 0.0, 0.0, 60.0, 10.0, "Regular Ag", json!({})),
        text(
            "bold",
            0.0,
            11.0,
            60.0,
            10.0,
            "Bold Ag",
            json!({"font": {"family": "sans-serif", "weight": 700, "italic": false}}),
        ),
        text(
            "italic",
            0.0,
            22.0,
            60.0,
            10.0,
            "Slanted Ag",
            json!({"font": {"family": "sans-serif", "weight": 400, "italic": true}}),
        ),
        text(
            "body",
            0.0,
            33.0,
            60.0,
            14.0,
            "Small body text\nin two lines",
            json!({"size": 9, "align": {"horizontal": "left", "vertical": "top"}}),
        ),
        text("r90", 62.0, 0.0, 8.0, 30.0, "R90", json!({"rotation": 90})),
        text(
            "r180",
            72.0,
            0.0,
            18.0,
            8.0,
            "R180",
            json!({"rotation": 180}),
        ),
        text(
            "r270",
            72.0,
            10.0,
            8.0,
            30.0,
            "R270",
            json!({"rotation": 270}),
        ),
        element(
            "stroke",
            0.0,
            50.0,
            20.0,
            12.0,
            json!({"type": "frame", "stroke": {"width": 0.5}, "corner_radius": 2}),
        ),
        element(
            "fill",
            22.0,
            50.0,
            12.0,
            12.0,
            json!({"type": "frame", "fill": true, "corner_radius": 3}),
        ),
        element(
            "diagonal",
            36.0,
            50.0,
            12.0,
            12.0,
            json!({"type": "line", "direction": "diagonal_up", "stroke": {"width": 0.4}}),
        ),
        element(
            "line",
            50.0,
            50.0,
            12.0,
            12.0,
            json!({"type": "line", "direction": "horizontal", "stroke": {"width": 1.0}}),
        ),
        element(
            "qr",
            0.0,
            64.0,
            24.0,
            24.0,
            json!({"type": "qr", "data": "https://example.com/stripsmith"}),
        ),
        element(
            "barcode",
            26.0,
            64.0,
            50.0,
            16.0,
            json!({"type": "barcode", "data": "STRIP-0042", "symbology": "code128", "show_text": true}),
        ),
        element(
            "png",
            0.0,
            90.0,
            20.0,
            20.0,
            json!({"type": "image", "asset": "assets/gradient.png", "fit": "cover", "dither": "floyd_steinberg"}),
        ),
        element(
            "svg",
            22.0,
            90.0,
            20.0,
            20.0,
            json!({"type": "image", "asset": "assets/logo.svg", "fit": "contain", "dither": "threshold"}),
        ),
        element(
            "svg-r90",
            44.0,
            90.0,
            14.0,
            14.0,
            json!({"type": "image", "asset": "assets/arrow.svg", "rotation": 90}),
        ),
        // Reaches past the left and bottom margins: clipped there.
        element(
            "bleed",
            -4.0,
            112.0,
            30.0,
            20.0,
            json!({"type": "frame", "fill": true}),
        ),
    ]
}

fn page(width: f64, height: f64, elements: Vec<Value>) -> Template {
    serde_json::from_value(json!({
        "name": "pdf",
        "media": {"type": "page", "width": width, "height": height,
                  "margins": {"left": 5, "right": 5, "top": 5, "bottom": 5}},
        "elements": elements
    }))
    .unwrap()
}

fn scene(t: &Template, res: &MemoryResources, dpi: u32) -> Scene {
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    renderer
        .scene(t, &Map::new(), RenderTarget::Page { dpi }, res)
        .unwrap()
        .scene
}

/// Returns the expected sheet ink (0 blank to 255 full) of `scene` on a
/// `w` × `h` dot sheet: the smooth raster inside the margins, turned and
/// centred as the page job places the bitmap.
fn expected_sheet(scene: &Scene, w: usize, h: usize) -> Vec<u8> {
    let LabelGeometry::Page(g) = scene.geometry() else {
        panic!("page scene expected");
    };
    let cov = Rasterizer::new()
        .rasterize_as(scene, RasterScale::DESIGN, None, RasterMode::Smooth)
        .unwrap();
    let (pins, lines) = g.feed_size();
    let dp = (w as isize - pins as isize) / 2;
    let dl = (h as isize - lines as isize) / 2;
    let mut sheet = vec![0u8; w * h];
    let (x0, y0, x1, y1) = g.content_dots();
    for y in y0..y1 {
        for x in x0..x1 {
            let (line, pin) = g.to_feed(x, y);
            let (col, row) = (pin as isize + dp, line as isize + dl);
            if (0..w as isize).contains(&col) && (0..h as isize).contains(&row) {
                sheet[row as usize * w + col as usize] = cov.get(x, y);
            }
        }
    }
    sheet
}

/// Reads a binary 8-bit PGM (P5) as (width, height, grey).
fn read_pgm(path: &Path) -> (usize, usize, Vec<u8>) {
    let data = std::fs::read(path).unwrap();
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while data[i].is_ascii_whitespace() {
            i += 1;
        }
        if data[i] == b'#' {
            while data[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while !data[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8(data[start..i].to_vec()).unwrap());
    }
    assert_eq!(fields[0], "P5");
    assert_eq!(fields[3], "255");
    let (w, h): (usize, usize) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    (w, h, data[i + 1..i + 1 + w * h].to_vec())
}

/// Result of one comparison.
#[derive(Debug)]
struct Diff {
    inked: usize,
    differing: usize,
    mean_abs: f64,
}

/// Returns the size of `paper` in dots.
fn paper_dots(paper: Paper, dpi: u32) -> (usize, usize) {
    let dots = |mm: f64| (mm / 25.4 * f64::from(dpi)).round() as usize;
    (dots(paper.width_mm), dots(paper.height_mm))
}

/// Writes `scenes` as a PDF on `paper` and compares each page with the
/// expected sheet.
fn compare(name: &str, scenes: &[Scene], paper: Paper, dpi: u32) -> Vec<Diff> {
    let (w, h) = paper_dots(paper, dpi);
    let expected: Vec<_> = scenes.iter().map(|s| expected_sheet(s, w, h)).collect();
    compare_document(
        name,
        &pdf::write(scenes, paper).unwrap(),
        &expected,
        paper,
        dpi,
    )
}

/// Renders each page of `doc` with `pdftoppm` at `dpi` and compares it with
/// its `expected` ink on `paper`.
fn compare_document(
    name: &str,
    doc: &[u8],
    expected: &[Vec<u8>],
    paper: Paper,
    dpi: u32,
) -> Vec<Diff> {
    let dir = std::env::temp_dir().join(format!(
        "stripsmith-pdf-raster-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("doc.pdf");
    std::fs::write(&file, doc).unwrap();
    let status = Command::new(PDFTOPPM)
        .args([
            "-r",
            &dpi.to_string(),
            "-gray",
            "-aa",
            "yes",
            "-aaVector",
            "yes",
        ])
        .arg(&file)
        .arg(dir.join("page"))
        .status()
        .unwrap();
    assert!(status.success());
    let (sheet_w, sheet_h) = paper_dots(paper, dpi);
    let mut out = Vec::new();
    for (n, expected) in expected.iter().enumerate() {
        let pages: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "pgm"))
            .collect();
        let suffix = format!("-{}.pgm", n + 1);
        let path = pages
            .iter()
            .find(|p| {
                let s = p.file_name().unwrap().to_string_lossy();
                s.starts_with("page-")
                    && s.ends_with(&suffix)
                    && s.trim_start_matches("page-")
                        .trim_end_matches(".pgm")
                        .trim_start_matches('0')
                        == (n + 1).to_string()
            })
            .unwrap_or_else(|| panic!("missing page {} in {pages:?}", n + 1));
        let (w, h, grey) = read_pgm(path);
        assert!(
            w.abs_diff(sheet_w) <= 1 && h.abs_diff(sheet_h) <= 1,
            "{name}: page {w}x{h}, sheet {sheet_w}x{sheet_h}"
        );
        if std::env::var_os("PDF_RASTER_KEEP").is_some() {
            let mut pgm = format!("P5\n{sheet_w} {sheet_h}\n255\n").into_bytes();
            pgm.extend(expected.iter().map(|v| 255 - v));
            std::fs::write(dir.join(format!("expected-{}.pgm", n + 1)), pgm).unwrap();
        }
        let (mut inked, mut differing, mut sum) = (0usize, 0usize, 0u64);
        let mut diff_image = RgbaImage::new(w.min(sheet_w) as u32, h.min(sheet_h) as u32);
        for y in 0..h.min(sheet_h) {
            for x in 0..w.min(sheet_w) {
                let actual = 255 - grey[y * w + x];
                let want = expected[y * sheet_w + x];
                if actual >= 128 || want >= 128 {
                    inked += 1;
                }
                let d = actual.abs_diff(want);
                sum += u64::from(d);
                if d > PIXEL_TOLERANCE {
                    differing += 1;
                }
                let px = if d > PIXEL_TOLERANCE {
                    Rgba([255, 0, 0, 255])
                } else {
                    let v = 255 - want;
                    Rgba([v, v, v, 255])
                };
                diff_image.put_pixel(x as u32, y as u32, px);
            }
        }
        diff_image
            .save(dir.join(format!("diff-{}.png", n + 1)))
            .unwrap();
        out.push(Diff {
            inked,
            differing,
            mean_abs: sum as f64 / (w.min(sheet_w) * h.min(sheet_h)) as f64,
        });
    }
    eprintln!("{name}: {out:?} (diff images in {})", dir.display());
    for (n, d) in out.iter().enumerate() {
        assert!(d.inked > 1000, "{name} page {}: little ink: {d:?}", n + 1);
        assert!(d.mean_abs < 2.0, "{name} page {}: {d:?}", n + 1);
        let share = d.differing as f64 / d.inked as f64;
        assert!(
            share <= MAX_DIFF_SHARE,
            "{name} page {}: {:.2} % of inked pixels differ: {d:?}",
            n + 1,
            share * 100.0
        );
    }
    if std::env::var_os("PDF_RASTER_KEEP").is_none() {
        std::fs::remove_dir_all(&dir).ok();
    }
    out
}

fn have_pdftoppm() -> bool {
    if Path::new(PDFTOPPM).exists() {
        return true;
    }
    eprintln!("skipped: {PDFTOPPM} missing");
    false
}

#[test]
fn portrait_page_matches_raster() {
    if !have_pdftoppm() {
        return;
    }
    let res = resources();
    let t = page(100.0, 130.0, elements());
    let s = scene(&t, &res, 300);
    compare(
        "portrait",
        &[s],
        Paper {
            width_mm: 100.0,
            height_mm: 130.0,
        },
        300,
    );
}

/// A landscape design lies turned 90° clockwise on the portrait sheet.
#[test]
fn landscape_page_matches_raster() {
    if !have_pdftoppm() {
        return;
    }
    let res = resources();
    let t = page(130.0, 100.0, elements());
    let s = scene(&t, &res, 300);
    compare(
        "landscape",
        &[s],
        Paper {
            width_mm: 100.0,
            height_mm: 130.0,
        },
        300,
    );
}

/// Paper within 0.5 mm of the page: the design is centred in whole dots,
/// and pages of several rows share fonts.
#[test]
fn centred_on_near_paper_with_two_pages() {
    if !have_pdftoppm() {
        return;
    }
    let res = resources();
    let a = scene(&page(100.0, 130.0, elements()), &res, 200);
    let mut other = elements();
    other.truncate(5);
    let b = scene(&page(100.0, 130.0, other), &res, 200);
    compare(
        "near-paper",
        &[a, b],
        Paper {
            width_mm: 100.4,
            height_mm: 129.6,
        },
        200,
    );
}

/// Returns the design of one label: text, code and shapes inside, and a
/// frame across the right and bottom label margins.
fn label_elements() -> Vec<Value> {
    vec![
        text("name", 0.0, 0.0, 26.0, 8.0, "{{ name }}", json!({})),
        text(
            "turned",
            34.0,
            0.0,
            6.0,
            20.0,
            "{{ name }}",
            json!({"rotation": 90}),
        ),
        element(
            "qr",
            0.0,
            9.0,
            15.0,
            15.0,
            json!({"type": "qr", "data": "https://example.com/{{ name }}"}),
        ),
        element(
            "stroke",
            17.0,
            9.0,
            15.0,
            11.0,
            json!({"type": "frame", "stroke": {"width": 0.5}, "corner_radius": 2}),
        ),
        element(
            "bleed",
            20.0,
            25.0,
            100.0,
            100.0,
            json!({"type": "frame", "fill": true}),
        ),
    ]
}

/// Compares the PDF of a label sheet with its composed bitmaps, and both
/// with the smooth raster of every label placed here from the corners in
/// mm. Two sheets of 2 × 3 labels (turned: 3 × 2), the last one partly
/// filled, on paper 0.4 mm off.
fn compare_label_sheets(name: &str, turned: bool) {
    let dpi = 300;
    let mut t: Template = serde_json::from_value(json!({
        "name": "sheet",
        "media": {"type": "label_sheet", "width": 100, "height": 130, "columns": 2, "rows": 3,
                  "gap": {"x": 2, "y": 3},
                  "sheet_margins": {"left": 4, "right": 5, "top": 6, "bottom": 7},
                  "label_margins": {"left": 2, "right": 1.5, "top": 1, "bottom": 2.5}},
        "fields": [{"name": "name"}],
        "elements": label_elements()
    }))
    .unwrap();
    if turned {
        let sheet = t.media.as_label_sheet().unwrap().turned();
        t.media = Media::LabelSheet(sheet);
    }
    let media = t.media.as_label_sheet().unwrap().clone();
    let res = resources();
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    let names = ["Ada", "Bo", "Cleo", "Dag", "Eva", "Finn", "Gro", "Hal"];
    let scenes: Vec<Scene> = names
        .iter()
        .map(|n| {
            let row = Map::from_iter([("name".to_owned(), json!(n))]);
            renderer
                .scene(&t, &row, RenderTarget::Page { dpi }, &res)
                .unwrap()
                .scene
        })
        .collect();
    let layout = SheetLayout::new(&media, dpi).unwrap();
    let pages: Vec<_> = layout
        .compose(names.len(), &FillFromStart)
        .unwrap()
        .iter()
        .map(|s| layout.page(s, |i| &scenes[i]).unwrap())
        .collect();
    assert_eq!(pages.len(), 2);

    let paper = Paper {
        width_mm: 100.4,
        height_mm: 129.6,
    };
    let (w, h) = paper_dots(paper, dpi);
    let dots = |mm: f64| (mm / 25.4 * f64::from(dpi)).round() as usize;
    let (sheet_w, sheet_h) = (dots(media.paper.width), dots(media.paper.height));
    let (pins, lines) = match turned {
        false => (sheet_w, sheet_h),
        true => (sheet_h, sheet_w),
    };
    // Whole-dot centring of the whole sheet.
    let dp = (w as isize - pins as isize) / 2;
    let dl = (h as isize - lines as isize) / 2;
    let mut rasterizer = Rasterizer::new();
    let mut expected = vec![vec![0u8; w * h]; 2];
    for (i, scene) in scenes.iter().enumerate() {
        let LabelGeometry::Page(g) = scene.geometry() else {
            panic!("page scene expected");
        };
        let feed = if turned {
            Orientation::Horizontal
        } else {
            Orientation::Vertical
        };
        assert_eq!(g.orientation, feed);
        let cov = rasterizer
            .rasterize_as(scene, RasterScale::DESIGN, None, RasterMode::Smooth)
            .unwrap();
        let columns = media.columns.get() as usize;
        let (column, row) = (i % 6 % columns, i % 6 / columns);
        let corner = media.cell_corner(column as u32, row as u32).unwrap();
        let (x0, y0, x1, y1) = g.content_dots();
        for y in y0..y1 {
            for x in x0..x1 {
                let (sx, sy) = (dots(corner.x) + x, dots(corner.y) + y);
                let (line, pin) = if turned {
                    (sx, sheet_h - 1 - sy)
                } else {
                    (sy, sx)
                };
                let (line, pin) = (line as isize + dl, pin as isize + dp);
                if (0..h as isize).contains(&line) && (0..w as isize).contains(&pin) {
                    expected[i / 6][line as usize * w + pin as usize] = cov.get(x, y);
                }
            }
        }
    }
    let doc = pdf::write_pages(&pages, paper).unwrap();
    compare_document(name, &doc, &expected, paper, dpi);

    for (page, expected) in pages.iter().zip(&expected) {
        let bitmap: Bitmap = page.bitmap(&mut rasterizer).unwrap();
        assert_eq!((bitmap.width(), bitmap.length()), (pins, lines));
        let differing = (0..h)
            .flat_map(|line| (0..w).map(move |pin| (line, pin)))
            .filter(|&(line, pin)| {
                let at = |v: usize, d: isize| v.checked_add_signed(-d).unwrap_or(usize::MAX);
                let ink = bitmap.get(at(line, dl), at(pin, dp));
                ink != (expected[line * w + pin] >= INK_THRESHOLD)
            })
            .count();
        assert_eq!(differing, 0, "{name}: bitmap differs from raster");
    }
}

#[test]
fn label_sheets_match_raster() {
    if have_pdftoppm() {
        compare_label_sheets("label-sheet", false);
    }
}

/// A landscape sheet turns as a whole, its labels with it.
#[test]
fn landscape_label_sheets_match_raster() {
    if have_pdftoppm() {
        compare_label_sheets("label-sheet-landscape", true);
    }
}

/// Variable font at an intermediate weight: the outline must follow the
/// `wght` axis as the rasterizer does. Uses a variable font of the system;
/// skipped without one.
#[test]
fn variable_weight_matches_raster() {
    if !have_pdftoppm() {
        return;
    }
    let Some((path, family)) = variable_font() else {
        eprintln!("skipped: no variable font with a wght axis found");
        return;
    };
    let mut res = resources();
    res.fonts
        .insert("variable.ttf".to_owned(), std::fs::read(&path).unwrap());
    let elements = [300, 650, 900]
        .iter()
        .enumerate()
        .map(|(i, w)| {
            text(
                &format!("w{w}"),
                0.0,
                i as f64 * 12.0,
                80.0,
                11.0,
                "Weight Ag",
                json!({"font": {"family": family, "weight": w, "italic": false}}),
            )
        })
        .collect();
    let t = page(100.0, 60.0, elements);
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    let label = renderer
        .scene(&t, &Map::new(), RenderTarget::Page { dpi: 300 }, &res)
        .unwrap();
    // fontdb lists a variable font at its default weight, so other
    // weights report a substituted face while the `wght` axis varies.
    assert!(
        label
            .issues
            .iter()
            .all(|i| i.code == RenderIssueCode::FontFaceSubstituted),
        "{:?}",
        label.issues
    );
    let cov = Rasterizer::new()
        .rasterize_as(&label.scene, RasterScale::DESIGN, None, RasterMode::Smooth)
        .unwrap();
    let band = |i: usize| -> u64 {
        let dots = |mm: f64| (mm / 25.4 * 300.0).round() as usize;
        let (y0, y1) = (dots(5.0 + 12.0 * i as f64), dots(16.0 + 12.0 * i as f64));
        (y0..y1)
            .flat_map(|y| (0..cov.width()).map(move |x| (x, y)))
            .map(|(x, y)| u64::from(cov.get(x, y)))
            .sum()
    };
    let (light, mid, heavy) = (band(0), band(1), band(2));
    assert!(
        light < mid && mid < heavy,
        "ink by weight: {light}, {mid}, {heavy}"
    );
    compare(
        "variable",
        &[label.scene],
        Paper {
            width_mm: 100.0,
            height_mm: 60.0,
        },
        300,
    );
}

/// Returns an upright variable font with a `wght` axis and its family.
fn variable_font() -> Option<(PathBuf, String)> {
    let mut stack = vec![PathBuf::from("/usr/share/fonts")];
    let mut found = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && name.ends_with(".ttf")
                && name.contains("wght]")
                && !name.contains("Italic")
            {
                found.push(p);
            }
        }
    }
    found.sort();
    found.into_iter().find_map(|p| {
        let data = std::fs::read(&p).ok()?;
        let face = ttf_parser::Face::parse(&data, 0).ok()?;
        face.variation_axes()
            .into_iter()
            .find(|a| a.tag == ttf_parser::Tag::from_bytes(b"wght"))?;
        let family = face
            .names()
            .into_iter()
            .filter(|n| n.name_id == ttf_parser::name_id::FAMILY && n.is_unicode())
            .find_map(|n| n.to_string())?;
        Some((p, family))
    })
}
