use std::num::NonZeroU32;

use serde_json::{Map, Value, json};
use stripsmith_model::{Bitmap, LabelGap, PaperSpec, Template};

use super::*;
use crate::scene::{LabelScene, RasterScale, Rasterizer, pdf};
use crate::{
    MemoryResources, Orientation, PreviewMode, RenderTarget, Renderer, RendererOptions, test_util,
};

fn n(v: u32) -> NonZeroU32 {
    NonZeroU32::new(v).unwrap()
}

fn grid(columns: u32, rows: u32) -> SheetGrid {
    SheetGrid {
        columns: n(columns),
        rows: n(rows),
    }
}

fn padding(left: f64, right: f64, top: f64, bottom: f64) -> Padding {
    Padding {
        left,
        right,
        top,
        bottom,
    }
}

fn plain_sheet(width: f64, height: f64, columns: u32, rows: u32) -> LabelSheetMedia {
    LabelSheetMedia::new(PaperSpec::new(width, height, 300), n(columns), n(rows))
}

/// Returns a 60 × 80 mm portrait sheet of 2 × 3 labels with another value
/// in every margin and gap.
fn small_sheet() -> LabelSheetMedia {
    LabelSheetMedia {
        gap: LabelGap { x: 1.5, y: 0.7 },
        sheet_margins: padding(3.0, 4.0, 5.0, 2.0),
        label_margins: padding(1.0, 2.0, 1.5, 0.5),
        ..plain_sheet(60.0, 80.0, 2, 3)
    }
}

/// Returns a template on `media` with a field `name` as text, a square in
/// the top-left corner and a filled frame past the right and bottom edge.
fn template(media: Value) -> Template {
    let element = |id: &str, [x, y, w, h]: [f64; 4], kind: Value| {
        json!({"id": id, "position": {"x": x, "y": y}, "size": {"width": w, "height": h},
               "kind": kind})
    };
    serde_json::from_value(json!({
        "name": "t",
        "media": media,
        "fields": [{"name": "name", "when_missing": "required"}],
        "elements": [
            element("text", [3.0, 0.0, 18.0, 6.0], json!({"type": "text", "content": "{{ name }}",
                "font": {"family": "DejaVu Sans"}, "size": 10})),
            element("corner", [0.0, 0.0, 2.0, 2.0], json!({"type": "frame", "fill": true})),
            element("bleed", [12.0, 12.0, 200.0, 200.0], json!({"type": "frame", "fill": true})),
        ]
    }))
    .unwrap()
}

fn media(m: &LabelSheetMedia) -> Value {
    serde_json::to_value(stripsmith_model::Media::LabelSheet(m.clone())).unwrap()
}

fn row(name: &str) -> Map<String, Value> {
    Map::from_iter([("name".to_owned(), name.into())])
}

/// Returns one scene per name on `t` at `dpi`.
fn scenes(t: &Template, names: &[&str], dpi: u32) -> Vec<LabelScene> {
    let mut r = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    let res = test_util::fixture_resources();
    names
        .iter()
        .map(|name| {
            r.scene(t, &row(name), RenderTarget::Page { dpi }, &res)
                .unwrap()
        })
        .collect()
}

/// Returns the (x, y) ink dots of a bitmap of `page` in the design view.
fn design_ink(page: &PageGeometry, b: &Bitmap) -> Vec<(usize, usize)> {
    let (w, h) = page.size_dots();
    assert_eq!((b.width(), b.length()), page.feed_size());
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let (line, pin) = page.to_feed(x, y);
            b.get(line, pin)
        })
        .collect()
}

#[test]
fn corners_round_on_their_own() {
    let gap = LabelSheetMedia {
        gap: LabelGap { x: 1.3, y: 0.4 },
        sheet_margins: padding(4.0, 6.0, 10.0, 12.0),
        ..plain_sheet(210.0, 297.0, 13, 27)
    };
    for media in [
        plain_sheet(210.0, 297.0, 13, 27),
        gap.clone(),
        gap.turned(),
        small_sheet(),
    ] {
        for dpi in [180, 203, 300, 600] {
            let layout = SheetLayout::new(&media, dpi).unwrap();
            let (sheet_w, sheet_h) = layout.sheet().size_dots();
            let (w, h) = layout.label().size_dots();
            for (label, axis) in [
                (w, stripsmith_model::Axis::X),
                (h, stripsmith_model::Axis::Y),
            ] {
                let mm = mm_to_dots(media.label_size(axis), dpi);
                assert!((0.0..1.0).contains(&(mm - label as f64)), "{label} of {mm}");
            }
            for row in 0..media.rows.get() {
                for column in 0..media.columns.get() {
                    let mm = media.cell_corner(column, row).unwrap();
                    let at = layout.corner(column, row).unwrap();
                    assert!((at.x as f64 - mm_to_dots(mm.x, dpi)).abs() <= 0.5);
                    assert!((at.y as f64 - mm_to_dots(mm.y, dpi)).abs() <= 0.5);
                    // Labels neither overlap nor leave the sheet.
                    let next = layout.corner(column + 1, row).map_or(sheet_w, |p| p.x);
                    let below = layout.corner(column, row + 1).map_or(sheet_h, |p| p.y);
                    assert!(at.x + w <= next, "{dpi} dpi column {column}");
                    assert!(at.y + h <= below, "{dpi} dpi row {row}");
                }
            }
            assert_eq!(layout.corner(media.columns.get(), 0), None);
            assert_eq!(layout.corner(0, media.rows.get()), None);
        }
    }
    // 210 / 13 mm are 190.79 dots: 12 rounded steps would be 2292.
    let layout = SheetLayout::new(&plain_sheet(210.0, 297.0, 13, 1), 300).unwrap();
    assert_eq!(layout.label().size_dots().0, 190);
    assert_eq!(layout.corner(12, 0).unwrap().x, 2290);
}

/// Corners on half dots round the same way over the whole sheet, whatever
/// the last bits of the position in mm.
#[test]
fn half_dots_round_alike() {
    for (pitch, count) in [(7.62, 40), (12.7, 20), (2.54, 60)] {
        // 37.5 dots at 600 dpi.
        let margin = 1.5875;
        let media = LabelSheetMedia {
            sheet_margins: padding(margin, 5.0, margin, 5.0),
            ..plain_sheet(
                margin + 5.0 + pitch * f64::from(count),
                margin + 5.0 + pitch * f64::from(count),
                count,
                count,
            )
        };
        let layout = SheetLayout::new(&media, 600).unwrap();
        let size = (pitch / 25.4 * 600.0).round() as usize;
        assert_eq!(layout.label().size_dots(), (size, size));
        for i in 0..count {
            let at = layout.corner(i, i).unwrap();
            let expected = 38 + size * i as usize;
            assert_eq!((at.x, at.y), (expected, expected), "{pitch} mm, {i}");
        }
    }
}

#[test]
fn unusable_layouts_are_refused() {
    let m = plain_sheet(210.0, 297.0, 3, 8);
    assert_eq!(
        SheetLayout::new(&m, 0).unwrap_err().to_string(),
        "[render error]: Invalid resolution 0 dpi, expected positive"
    );
    let narrow = LabelSheetMedia {
        label_margins: Padding::uniform(20.0),
        ..m
    };
    let e = SheetLayout::new(&narrow, 300).unwrap_err().to_string();
    assert_eq!(
        e,
        "[render error]: Invalid label size 70 × 37.12 mm, expected positive size inside margins"
    );
    let t = template(media(&narrow));
    let rendered = Renderer::new(RendererOptions {
        system_fonts: false,
    })
    .render(
        &t,
        &row("a"),
        RenderTarget::Page { dpi: 300 },
        &MemoryResources::default(),
    );
    assert_eq!(rendered.unwrap_err().to_string(), e);
    // The grid has no upper limit: nothing is stored per cell.
    let huge = plain_sheet(210.0, 297.0, u32::MAX, u32::MAX);
    let layout = SheetLayout::new(&huge, 300).unwrap();
    assert_eq!(layout.compose(2, &FillFromStart).unwrap().len(), 1);
}

fn cell(sheet: usize, column: u32, row: u32) -> SheetCell {
    SheetCell { sheet, column, row }
}

#[test]
fn fill_from_start_runs_across_then_down() {
    let cells = allocate_cells(8, grid(2, 3), &FillFromStart).unwrap();
    let expected = [
        cell(0, 0, 0),
        cell(0, 1, 0),
        cell(0, 0, 1),
        cell(0, 1, 1),
        cell(0, 0, 2),
        cell(0, 1, 2),
        cell(1, 0, 0),
        cell(1, 1, 0),
    ];
    assert_eq!(cells, expected);
    assert_eq!(allocate_cells(0, grid(2, 3), &FillFromStart), Ok(vec![]));
}

/// Skips the cells used before.
struct StartAt(usize);

impl SheetAllocator for StartAt {
    fn allocate(&self, labels: usize, grid: SheetGrid) -> Vec<SheetCell> {
        FillFromStart
            .allocate(labels + self.0, grid)
            .split_off(self.0)
    }
}

/// Puts each label into the cell listed for it.
struct Fixed(Vec<SheetCell>);

impl SheetAllocator for Fixed {
    fn allocate(&self, _: usize, _: SheetGrid) -> Vec<SheetCell> {
        self.0.clone()
    }
}

#[test]
fn allocators_decide_the_cells() {
    let layout = SheetLayout::new(&small_sheet(), 300).unwrap();
    let map = Fixed(vec![cell(usize::MAX, 1, 2), cell(4, 0, 1), cell(4, 1, 0)]);
    let allocators: [(&dyn SheetAllocator, &[SheetCell]); 2] = [
        (&StartAt(5), &[cell(0, 1, 2), cell(1, 0, 0), cell(1, 1, 0)]),
        (&map, &map.0),
    ];
    for (allocator, expected) in allocators {
        assert_eq!(
            allocate_cells(3, layout.grid(), allocator).unwrap(),
            expected
        );
    }
    let placed = |label: usize, column, row| PlacedLabel {
        label,
        corner: layout.corner(column, row).unwrap(),
    };
    assert_eq!(
        layout.compose(3, &StartAt(5)).unwrap(),
        [
            ComposedSheet {
                sheet: 0,
                labels: vec![placed(0, 1, 2)]
            },
            ComposedSheet {
                sheet: 1,
                labels: vec![placed(1, 0, 0), placed(2, 1, 0)]
            },
        ]
    );
    // Sheets without labels are left out.
    assert_eq!(
        layout.compose(3, &map).unwrap(),
        [
            ComposedSheet {
                sheet: 4,
                labels: vec![placed(1, 0, 1), placed(2, 1, 0)]
            },
            ComposedSheet {
                sheet: usize::MAX,
                labels: vec![placed(0, 1, 2)]
            },
        ]
    );
    assert_eq!(layout.compose(0, &FillFromStart), Ok(vec![]));
}

#[test]
fn invalid_allocations_are_refused() {
    let layout = SheetLayout::new(&small_sheet(), 300).unwrap();
    for (cells, message) in [
        (
            vec![cell(0, 0, 0)],
            "[render error]: Invalid sheet cell count 1, expected 2",
        ),
        (
            vec![cell(0, 0, 0), cell(0, 1, 0), cell(0, 0, 1)],
            "[render error]: Invalid sheet cell count 3, expected 2",
        ),
        (
            vec![cell(0, 0, 0), cell(1, 2, 0)],
            "[render error]: Invalid cell for label 2: sheet 2, column 3, row 1, expected 2 columns and 3 rows",
        ),
        (
            vec![cell(0, 0, u32::MAX), cell(0, 0, 0)],
            "[render error]: Invalid cell for label 1: sheet 1, column 1, row 4294967296, expected 2 columns and 3 rows",
        ),
        (
            vec![cell(3, 1, 2), cell(3, 1, 2)],
            "[render error]: Duplicate cell for labels 1 and 2: sheet 4, column 2, row 3",
        ),
    ] {
        let e = layout.compose(2, &Fixed(cells)).unwrap_err();
        assert_eq!(e.to_string(), message);
    }
}

/// A label draws like a page of its size with its margins. The sheet gives
/// the feed direction, so a wide label compares in the design view.
#[test]
fn label_renders_like_a_page_of_its_size() {
    // 15.24 × 30.48 mm and 30.48 × 15.24 mm: whole dots at 300 dpi.
    for (width, height, columns, rows) in [(45.72, 60.96, 3, 2), (60.96, 76.2, 2, 5)] {
        let sheet = LabelSheetMedia {
            label_margins: padding(1.0, 2.0, 1.5, 0.5),
            ..plain_sheet(width, height, columns, rows)
        };
        let label = template(media(&sheet));
        let page = template(json!({
            "type": "page",
            "width": width / f64::from(columns), "height": height / f64::from(rows),
            "margins": {"left": 1.0, "right": 2.0, "top": 1.5, "bottom": 0.5}
        }));
        let (a, b) = (
            &scenes(&label, &["Ag"], 300)[0],
            &scenes(&page, &["Ag"], 300)[0],
        );
        assert_eq!(a.bounds, b.bounds);
        assert_eq!(a.issues, b.issues);
        let mut r = Rasterizer::new();
        let geometry = |s: &LabelScene| s.scene.geometry().as_page().unwrap().clone();
        assert_eq!(geometry(a).orientation, Orientation::Vertical);
        assert_eq!(geometry(a).size_dots(), geometry(b).size_dots());
        let ink = design_ink(&geometry(a), &a.scene.bitmap(&mut r).unwrap());
        assert!(!ink.is_empty());
        assert_eq!(
            ink,
            design_ink(&geometry(b), &b.scene.bitmap(&mut r).unwrap())
        );
        if columns == 3 {
            assert_eq!(a.scene.bitmap(&mut r), b.scene.bitmap(&mut r));
        }
        for mode in [PreviewMode::Dots, PreviewMode::Smooth] {
            let scale = RasterScale::new(0.6).unwrap();
            let mut image = |s: &LabelScene| {
                s.scene
                    .preview_image(&mut r, scale, mode, crate::Overlays::default(), &[])
                    .unwrap()
            };
            assert_eq!(image(a), image(b));
        }
        // The length runs along the feed of the sheet.
        assert_eq!(a.scene.length_mm(), height / f64::from(rows));
    }
}

/// Composed bitmaps hold the dots of every label at its corner, turned with
/// the sheet; previews at one pixel per dot show the same dots.
#[test]
fn sheets_hold_every_label_in_place() {
    let names = ["One", "Two", "Three", "Four", "Five", "Six", "Seven"];
    for m in [small_sheet(), small_sheet().turned()] {
        let labels = scenes(&template(media(&m)), &names, 150);
        let layout = SheetLayout::new(&m, 150).unwrap();
        let sheets = layout.compose(names.len(), &FillFromStart).unwrap();
        assert_eq!(
            sheets.iter().map(|s| s.labels.len()).collect::<Vec<_>>(),
            [6, 1]
        );
        let mut r = Rasterizer::new();
        for sheet in &sheets {
            let mut expected = Vec::new();
            for placed in &sheet.labels {
                let scene = &labels[placed.label].scene;
                let g = scene.geometry().as_page().unwrap();
                assert_eq!(g, &layout.label());
                for (x, y) in design_ink(g, &scene.bitmap(&mut r).unwrap()) {
                    expected.push((placed.corner.x + x, placed.corner.y + y));
                }
            }
            expected.sort_by_key(|&(x, y)| (y, x));
            let page = layout.page(sheet, |i| &labels[i].scene).unwrap();
            let ink = design_ink(page.geometry(), &page.bitmap(&mut r).unwrap());
            assert!(ink == expected, "{} labels differ", sheet.labels.len());

            let img = page
                .preview(&mut r, RasterScale::DESIGN, PreviewMode::Dots)
                .unwrap();
            let (w, h) = page.geometry().size_dots();
            assert_eq!(img.dimensions(), (w as u32, h as u32));
            let shown: Vec<_> = img
                .enumerate_pixels()
                .filter(|(_, _, p)| p.0 != [255; 4])
                .map(|(x, y, _)| (x as usize, y as usize))
                .collect();
            assert!(shown == expected, "preview differs");
            let small = page
                .preview(&mut r, RasterScale::new(0.31).unwrap(), PreviewMode::Smooth)
                .unwrap();
            assert_eq!(
                small.dimensions(),
                page.preview_size(RasterScale::new(0.31).unwrap())
            );
        }
    }
}

/// Outlines cover the edge dots of every cell and nothing inside, and leave
/// out labels too small to show one.
#[test]
fn outlines_follow_the_cells() {
    let white = image::Rgba([255; 4]);
    for m in [small_sheet(), small_sheet().turned()] {
        let layout = SheetLayout::new(&m, 150).unwrap();
        let (w, h) = layout.sheet().size_dots();
        let mut img = image::RgbaImage::from_pixel(w as u32, h as u32, white);
        layout.outline_labels(&mut img, RasterScale::DESIGN);
        let (lw, lh) = layout.label().size_dots();
        let grid = layout.grid();
        let corners: Vec<DotPoint> = (0..grid.rows.get())
            .flat_map(|row| (0..grid.columns.get()).map(move |column| (column, row)))
            .map(|(column, row)| layout.corner(column, row).unwrap())
            .collect();
        for (x, y, p) in img.enumerate_pixels() {
            let (x, y) = (x as usize, y as usize);
            let edge = corners.iter().any(|c| {
                let inside = (c.x..c.x + lw).contains(&x) && (c.y..c.y + lh).contains(&y);
                inside && (x == c.x || x == c.x + lw - 1 || y == c.y || y == c.y + lh - 1)
            });
            assert_eq!(*p != white, edge, "{x}, {y}");
        }
    }
    // Returns at once although the grid has 2^64 cells.
    let huge = SheetLayout::new(&plain_sheet(210.0, 297.0, u32::MAX, u32::MAX), 300).unwrap();
    let mut img = image::RgbaImage::from_pixel(10, 10, white);
    huge.outline_labels(&mut img, RasterScale::DESIGN);
    assert!(img.pixels().all(|p| *p == white));
}

/// A frame larger than the label fills the usable area of its own label and
/// nothing else, also without gap and margins.
#[test]
fn ink_stays_inside_its_label() {
    let bare = plain_sheet(60.0, 80.0, 7, 9);
    for m in [bare.clone(), bare.turned(), small_sheet()] {
        let mut t = template(media(&m));
        t.elements.retain(|e| e.node.id == "bleed");
        t.elements[0].position = stripsmith_model::Point::new(-50.0, -50.0);
        let labels = scenes(&t, &["x"], 300);
        let layout = SheetLayout::new(&m, 300).unwrap();
        let (x0, y0, x1, y1) = layout.label().content_dots();
        let at = layout.corner(0, 1).unwrap();
        let sheets = layout.compose(1, &Fixed(vec![cell(0, 0, 1)])).unwrap();
        let page = layout.page(&sheets[0], |i| &labels[i].scene).unwrap();
        let ink = design_ink(
            page.geometry(),
            &page.bitmap(&mut Rasterizer::new()).unwrap(),
        );
        let expected: Vec<_> = (at.y + y0..at.y + y1)
            .flat_map(|y| (at.x + x0..at.x + x1).map(move |x| (x, y)))
            .collect();
        assert!(ink == expected, "{} dots, {}", ink.len(), expected.len());
        let next = layout.corner(1, 2).unwrap();
        assert!(at.x + x1 <= next.x && at.y + y1 <= next.y);
    }
}

#[test]
fn stand_ins_show_in_previews_and_do_not_print() {
    let m = small_sheet();
    let labels = scenes(&template(media(&m)), &["One", " "], 150);
    let layout = SheetLayout::new(&m, 150).unwrap();
    let sheets = layout.compose(2, &FillFromStart).unwrap();
    let page = layout.page(&sheets[0], |i| &labels[i].scene).unwrap();
    let error = RenderError::MissingValue {
        fields: vec!["name".to_owned()],
    };
    let mut r = Rasterizer::new();
    assert_eq!(page.bitmap(&mut r), Err(error.clone()));
    let paper = pdf::Paper {
        width_mm: 60.0,
        height_mm: 80.0,
    };
    assert_eq!(
        pdf::write_pages(std::slice::from_ref(&page), paper),
        Err(error)
    );
    let img = page
        .preview(&mut r, RasterScale::DESIGN, PreviewMode::Smooth)
        .unwrap();
    let red: Vec<u32> = img
        .enumerate_pixels()
        .filter(|(_, _, p)| p[0] > p[1])
        .map(|(x, _, _)| x)
        .collect();
    let second = layout.corner(1, 0).unwrap().x as u32;
    assert!(!red.is_empty() && red.iter().all(|&x| x >= second));
}

/// A scene of the whole sheet lies beside the labels on the same dots, as
/// lines across a sheet need it.
#[test]
fn full_page_scenes_join_a_sheet() {
    for m in [small_sheet(), small_sheet().turned()] {
        let labels = scenes(&template(media(&m)), &["One"], 150);
        let layout = SheetLayout::new(&m, 150).unwrap();
        let whole = stripsmith_model::Media::Page(stripsmith_model::PageMedia {
            paper: m.paper,
            margins: Padding::default(),
        });
        let t = template(serde_json::to_value(whole).unwrap());
        let full = scenes(&t, &["Sheet"], 150);
        let sheets = layout.compose(1, &FillFromStart).unwrap();
        let mut r = Rasterizer::new();
        let mut page = layout.page(&sheets[0], |i| &labels[i].scene).unwrap();
        let mut expected = page.bitmap(&mut r).unwrap();
        page.place(&full[0].scene, DotPoint::default()).unwrap();
        crate::raster::blit(
            &mut expected,
            &full[0].scene.bitmap(&mut r).unwrap(),
            (0, 0),
        );
        assert!(page.bitmap(&mut r).unwrap() == expected);
        let paper = pdf::Paper {
            width_mm: 60.0,
            height_mm: 80.0,
        };
        assert!(pdf::write_pages(&[page], paper).is_ok());
    }
}

#[test]
fn pages_refuse_scenes_of_another_grid() {
    let m = small_sheet();
    let labels = scenes(&template(media(&m)), &["One"], 150);
    let turned = scenes(&template(media(&m.turned())), &["One"], 300);
    let layout = SheetLayout::new(&m, 300).unwrap();
    let place = |s: &LabelScene| {
        ScenePage::new(layout.sheet())
            .place(&s.scene, DotPoint::default())
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        place(&labels[0]),
        "[render error]: Invalid scene on page: 150 dpi vertical, expected 300 dpi vertical"
    );
    assert_eq!(
        place(&turned[0]),
        "[render error]: Invalid scene on page: 300 dpi horizontal, expected 300 dpi vertical"
    );
}
