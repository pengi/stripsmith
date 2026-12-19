use serde_json::{Map, Value, json};
use stripsmith_model::Template;

use super::*;
use crate::raster::Coverage;
use crate::{MemoryResources, PreviewMode, RenderTarget, Renderer, RendererOptions};

fn renderer() -> Renderer {
    Renderer::new(RendererOptions {
        system_fonts: false,
    })
}

fn resources() -> MemoryResources {
    let mut r = crate::test_util::fixture_resources();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/assets");
    for name in ["logo.svg", "arrow.svg"] {
        let data = std::fs::read(format!("{dir}/{name}")).unwrap();
        r.assets.insert(format!("assets/{name}"), data);
    }
    let gradient = RgbaImage::from_fn(64, 64, |x, y| {
        let v = ((x + y) * 2) as u8;
        image::Rgba([v, v, v, if x > 52 && y < 12 { 0 } else { 255 }])
    });
    r.assets.insert(
        "assets/gradient.png".to_owned(),
        crate::encode_png(&gradient).unwrap(),
    );
    r
}

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/templates/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Returns the tape fixture with every element kind, codes inverted on
/// black tape, and rotated text, images and codes.
pub(super) fn mixed_tape() -> Template {
    let mut t = fixture("elements_24mm");
    t["media"]["material"]["color"] = json!("black");
    t["media"]["material"]["text_color"] = json!("white");
    let rotations = [0, 90, 180, 270];
    for (i, e) in t["elements"].as_array_mut().unwrap().iter_mut().enumerate() {
        if !matches!(e["kind"]["type"].as_str(), Some("frame" | "line")) {
            e["kind"]["rotation"] = json!(rotations[i % 4]);
        }
    }
    // A barcode that does not fit draws the placeholder cross.
    t["elements"].as_array_mut().unwrap().push(json!(
        {"id": "small", "position": {"x": 184, "y": 0}, "size": {"width": 6, "height": 6},
         "kind": {"type": "barcode", "data": "STRIP-0042", "symbology": "code128"}}
    ));
    serde_json::from_value(t).unwrap()
}

pub(super) fn tape_scene(t: &Template) -> LabelScene {
    let profile = t.reference_profile().unwrap();
    renderer()
        .scene(t, &Map::new(), &profile, &resources())
        .unwrap()
}

fn crop(c: &Coverage, w: PixelRect) -> Coverage {
    let mut out = Coverage::new(w.width, w.height);
    for y in 0..w.height {
        for x in 0..w.width {
            let (sx, sy) = (w.x + x as i64, w.y + y as i64);
            if sx >= 0 && sy >= 0 {
                out.set(x, y, c.get(sx as usize, sy as usize));
            }
        }
    }
    out
}

fn window(x: i64, y: i64, width: usize, height: usize) -> PixelRect {
    PixelRect {
        x,
        y,
        width,
        height,
    }
}

fn assert_windows_match(scene: &Scene, scale: f64, windows: &[PixelRect]) {
    let mut r = Rasterizer::new();
    let scale = RasterScale::new(scale).unwrap();
    let full = r.rasterize(scene, scale, None).unwrap();
    assert!(
        (0..full.height()).any(|y| (0..full.width()).any(|x| full.is_ink(x, y))),
        "blank at {scale:?}"
    );
    for w in windows {
        let part = r.rasterize(scene, scale, Some(*w)).unwrap();
        let expected = crop(&full, *w);
        let diffs = (0..w.height)
            .flat_map(|y| (0..w.width).map(move |x| (x, y)))
            .filter(|&(x, y)| part.get(x, y) != expected.get(x, y))
            .count();
        assert_eq!(diffs, 0, "window {w:?} at {scale:?}");
    }
}

#[test]
fn scene_is_send_and_sync() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    send_sync::<Scene>();
    send_sync::<LabelScene>();
    send::<Rasterizer>();
}

#[test]
fn render_rasterizes_scene_at_design_grid() {
    let t = mixed_tape();
    let label = tape_scene(&t);
    let groups = label.scene.groups();
    assert!(groups.iter().any(|g| g.element_id() == "small"));
    let profile = t.reference_profile().unwrap();
    let rendered = renderer()
        .render(&t, &Map::new(), &profile, &resources())
        .unwrap();
    assert_eq!(
        label.clone().into_rendered(&mut Rasterizer::new()).unwrap(),
        rendered
    );
    let design = Rasterizer::new()
        .rasterize(&label.scene, RasterScale::DESIGN, None)
        .unwrap();
    assert_eq!((design.width(), design.height()), label.scene.size_dots());
    assert_eq!(label.scene.grid(), Dpi { x: 180, y: 180 });
}

/// Tiles that cut through every element, rotated text, codes and the
/// placeholder cross included, put together give the whole raster.
#[test]
fn windows_equal_crops_on_tape() {
    let label = tape_scene(&mixed_tape());
    let (w, h) = label.scene.size_dots();
    for scale in [0.37, 1.0, 2.5] {
        let sw = (w as f64 * scale).round() as i64;
        let sh = (h as f64 * scale).round() as i64;
        let mut windows = vec![window(-7, -3, 50, 40), window(sw - 40, sh - 30, 80, 60)];
        for y in (-5..sh).step_by(53) {
            for x in (-3..sw).step_by(97) {
                windows.push(window(x, y, 97, 53));
            }
        }
        assert_windows_match(&label.scene, scale, &windows);
    }
}

#[test]
fn windows_equal_crops_on_page() {
    let mut t = fixture("rotations_12mm");
    t["media"] = json!({"type": "page", "width": 148, "height": 105});
    let mut elements = fixture("elements_24mm")["elements"].clone();
    for e in elements.as_array_mut().unwrap() {
        e["position"]["y"] = json!(e["position"]["y"].as_f64().unwrap() + 20.0);
        e["position"]["x"] = json!(e["position"]["x"].as_f64().unwrap() * 0.7);
    }
    t["elements"]
        .as_array_mut()
        .unwrap()
        .extend(elements.as_array().unwrap().iter().cloned());
    let t: Template = serde_json::from_value(t).unwrap();
    let label = renderer()
        .scene(
            &t,
            &Map::new(),
            RenderTarget::Page { dpi: 300 },
            &resources(),
        )
        .unwrap();
    for scale in [0.25, 1.0, 1.7] {
        let s = |v: f64| (v * scale) as i64;
        let windows = [
            window(s(100.0), s(30.0), 300, 200),
            window(s(400.0), s(250.0), 257, 311),
            window(s(900.0), s(200.0), 150, 400),
        ];
        assert_windows_match(&label.scene, scale, &windows);
    }
}

/// A zoomed-in window of a page-sized frame allocates only the window:
/// the whole frame at this scale would be about 3 billion pixels.
#[test]
fn window_limits_group_buffers() {
    let t: Template = serde_json::from_value(json!({
        "name": "frame",
        "media": {"type": "page", "width": 210, "height": 297},
        "elements": [{"id": "frame", "position": {"x": 0, "y": 0},
                      "size": {"width": 200, "height": 287},
                      "kind": {"type": "frame", "stroke": {"width": 1}, "corner_radius": 5}}]
    }))
    .unwrap();
    let label = renderer()
        .scene(
            &t,
            &Map::new(),
            RenderTarget::Page { dpi: 300 },
            &resources(),
        )
        .unwrap();
    let scale = RasterScale::new(20.0).unwrap();
    let mut r = Rasterizer::new();
    assert!(matches!(
        r.rasterize(&label.scene, scale, None),
        Err(crate::RenderError::RasterTooLarge { .. })
    ));
    // The left edge of the stroke: 5 mm margin = 59 dots = 1181 px.
    let part = r
        .rasterize(&label.scene, scale, Some(window(1100, 30_000, 200, 100)))
        .unwrap();
    assert!(part.is_ink(1181 - 1100 + 20, 50));
    assert!(!part.is_ink(1181 - 1100 - 5, 50));
}

fn page_scene() -> LabelScene {
    let mut t = fixture("elements_24mm");
    t["media"] = json!({"type": "page", "width": 200, "height": 40,
                        "margins": {"top": 3, "bottom": 4, "left": 6, "right": 2}});
    let t: Template = serde_json::from_value(t).unwrap();
    renderer()
        .scene(
            &t,
            &Map::new(),
            RenderTarget::Page { dpi: 180 },
            &resources(),
        )
        .unwrap()
}

/// Returns `img` cut to `w`; pixels outside it transparent.
fn crop_rgba(img: &RgbaImage, w: PixelRect) -> RgbaImage {
    RgbaImage::from_fn(w.width as u32, w.height as u32, |x, y| {
        let (sx, sy) = (w.x + i64::from(x), w.y + i64::from(y));
        if sx < 0 || sy < 0 || sx >= i64::from(img.width()) || sy >= i64::from(img.height()) {
            image::Rgba([0, 0, 0, 0])
        } else {
            *img.get_pixel(sx as u32, sy as u32)
        }
    })
}

/// Printer-dot windows equal the same part of the preview of the
/// rendered label, inverted codes on black tape, the clear tape
/// checkerboard and the page margins included.
#[test]
fn dot_previews_equal_rendered_preview() {
    let mut clear = mixed_tape();
    clear.media.as_tape_mut().unwrap().common.material.color = stripsmith_model::Color::Clear;
    let labels = [tape_scene(&mixed_tape()), tape_scene(&clear), page_scene()];
    let mut r = Rasterizer::new();
    for label in labels {
        let rendered = label.clone().into_rendered(&mut Rasterizer::new()).unwrap();
        for scale in [0.5, 1.0, 2.5] {
            let expected = rendered.preview(&crate::PreviewOptions {
                scale: scale as f32,
                ..Default::default()
            });
            let s = RasterScale::new(scale).unwrap();
            let (w, h) = label.scene.preview_size(s);
            assert_eq!((w, h), expected.dimensions(), "size at {scale}");
            let whole = window(0, 0, w as usize, h as usize);
            let windows = [
                whole,
                window(-5, -3, 60, 40),
                window(i64::from(w) / 3, 7, 101, i64::from(h) as usize),
                window(i64::from(w) - 30, i64::from(h) - 20, 50, 40),
            ];
            for win in windows {
                let got = label
                    .scene
                    .preview(&mut r, s, win, crate::PreviewMode::Dots)
                    .unwrap();
                assert!(got == crop_rgba(&expected, win), "{win:?} at {scale}");
            }
        }
    }
}

/// A smooth preview blends coverage between media and ink colour, shows
/// images in grey instead of dithered dots, and keeps ink out of the page
/// margins.
#[test]
fn smooth_preview_blends_and_shades_images() {
    let label = tape_scene(&serde_json::from_value(fixture("elements_24mm")).unwrap());
    let mut r = Rasterizer::new();
    let s = RasterScale::DESIGN;
    let (w, h) = label.scene.preview_size(s);
    let whole = window(0, 0, w as usize, h as usize);
    let smooth = label
        .scene
        .preview(&mut r, s, whole, crate::PreviewMode::Smooth)
        .unwrap();
    let dots = label
        .scene
        .preview(&mut r, s, whole, crate::PreviewMode::Dots)
        .unwrap();
    let greys = |img: &RgbaImage| img.pixels().filter(|p| p[0] > 40 && p[0] < 215).count();
    assert!(greys(&smooth) > greys(&dots) + 1000, "antialiased edges");
    assert_eq!(greys(&dots), 0, "dots are ink or tape");
    // The gradient image (`image-2`, 18 mm from x = 132 mm): grey levels
    // vary smoothly along a row instead of alternating dots.
    let geometry = label.scene.geometry().as_tape().unwrap().clone();
    let top = (f64::from(h) - f64::from(geometry.tape_width.pin_count)) / 2.0;
    let y = (top + 70.0).round() as u32;
    let x0 = ((2.0 + 134.0) / 25.4 * 180.0) as u32;
    let row: Vec<i32> = (x0..x0 + 60)
        .map(|x| i32::from(smooth.get_pixel(x, y)[0]))
        .collect();
    let jumps = row.windows(2).filter(|p| (p[0] - p[1]).abs() > 100).count();
    assert_eq!(jumps, 0, "{row:?}");
    let dot_row: Vec<i32> = (x0..x0 + 60)
        .map(|x| i32::from(dots.get_pixel(x, y)[0]))
        .collect();
    assert!(dot_row.windows(2).filter(|p| p[0] != p[1]).count() > 5);

    let page = page_scene();
    let s = RasterScale::new(0.5).unwrap();
    let (w, h) = page.scene.preview_size(s);
    let img = page
        .scene
        .preview(
            &mut r,
            s,
            window(0, 0, w as usize, h as usize),
            crate::PreviewMode::Smooth,
        )
        .unwrap();
    // Paper in the 6 mm left margin, though elements reach into it.
    let margin = (6.0 / 25.4 * 180.0 * 0.5) as u32 - 1;
    assert!((0..h).all(|y| (0..margin).all(|x| img.get_pixel(x, y).0 == [255, 255, 255, 255])));
    assert!(img.pixels().any(|p| p[0] < 100));
}

#[test]
fn invalid_scale_is_error() {
    for s in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(RasterScale::new(s).is_err());
    }
    assert_eq!(
        RasterScale::new(0.0).unwrap_err().to_string(),
        "[render error]: Invalid raster scale 0, expected positive"
    );
    let label = tape_scene(&mixed_tape());
    let scale = label.scene.scale_for_px_per_mm(180.0 / 25.4).unwrap();
    assert!((scale.px_per_dot() - 1.0).abs() < 1e-12);
}

/// Returns an A4 page at 600 dpi with a text, an image, an SVG and a frame
/// that all reach past a window of a zoomed-in view.
fn zoom_scene() -> Scene {
    let t: Template = serde_json::from_value(json!({
        "name": "zoom",
        "media": {"type": "page", "width": 210, "height": 297},
        "elements": [
            {"id": "text", "position": {"x": 0, "y": 0}, "size": {"width": 100, "height": 20},
             "kind": {"type": "text", "content": "Zoomed Ag", "size": 48,
                      "font": {"family": "sans-serif", "weight": 400, "italic": true}}},
            {"id": "png", "position": {"x": 0, "y": 25}, "size": {"width": 60, "height": 60},
             "kind": {"type": "image", "asset": "assets/gradient.png"}},
            {"id": "svg", "position": {"x": 70, "y": 25}, "size": {"width": 60, "height": 60},
             "kind": {"type": "image", "asset": "assets/logo.svg", "rotation": 90}}
        ]
    }))
    .unwrap();
    renderer()
        .scene(
            &t,
            &Map::new(),
            RenderTarget::Page { dpi: 600 },
            &resources(),
        )
        .unwrap()
        .scene
}

/// A zoomed-in smooth view draws large text, images and SVG from the
/// window alone; averaged over design dots it shows what the design grid
/// holds there.
#[test]
fn zoomed_smooth_window_matches_design_grid() {
    let scene = zoom_scene();
    let mut r = Rasterizer::new();
    let mut smooth = |scale: f64, win: PixelRect| {
        let s = RasterScale::new(scale).unwrap();
        r.rasterize_as(&scene, s, Some(win), RasterMode::Smooth)
            .unwrap()
    };
    let (n, zoom) = (30usize, 24usize);
    // Design dots of the text, of the image and of the rotated SVG.
    for (x0, y0, x1, y1) in [
        (118, 118, 1400, 590),
        (118, 709, 1535, 2126),
        (1772, 709, 3189, 2126),
    ] {
        // The window with the most contrast: an edge, not a flat area.
        let part = smooth(1.0, window(x0, y0, (x1 - x0) as usize, (y1 - y0) as usize));
        let contrast = |x: usize, y: usize| {
            let dots = (0..n * n).map(|i| part.get(x + i % n, y + i / n));
            dots.clone().max().unwrap() - dots.min().unwrap()
        };
        let (u, v) = (0..part.height() - n)
            .step_by(n)
            .flat_map(|v| (0..part.width() - n).step_by(n).map(move |u| (u, v)))
            .max_by_key(|&(u, v)| contrast(u, v))
            .unwrap();
        assert!(contrast(u, v) > 100, "{x0}, {y0}: no edge");
        let (x, y) = (x0 + u as i64, y0 + v as i64);
        let design = smooth(1.0, window(x, y, n, n));
        let z = zoom as i64;
        let big = smooth(zoom as f64, window(x * z, y * z, n * zoom, n * zoom));
        let mut off = 0;
        for v in 0..n {
            for u in 0..n {
                let sum: u32 = (0..zoom * zoom)
                    .map(|i| u32::from(big.get(u * zoom + i % zoom, v * zoom + i / zoom)))
                    .sum();
                let mean = sum / (zoom * zoom) as u32;
                off += usize::from(mean.abs_diff(u32::from(design.get(u, v))) > 100);
            }
        }
        // The design grid rounds baselines to whole dots, so text edges
        // move by up to one dot.
        assert!(off <= n * n / 20, "window at {x}, {y}: {off} dots differ");
    }
}

/// Returns elements that use the required fields `name` and `code`, plain
/// text that uses none, and a required field `spare` no element uses.
fn required_fields(media: Value) -> Template {
    let font = json!({"family": "DejaVu Sans"});
    serde_json::from_value(json!({
        "name": "required",
        "media": media,
        "fields": [{"name": "name", "when_missing": "required"},
                   {"name": "code", "when_missing": "required"},
                   {"name": "spare", "when_missing": "required"}],
        "elements": [
            {"id": "plain", "position": {"x": 1, "y": 1}, "size": {"width": 20, "height": 4},
             "kind": {"type": "text", "content": "God Jul", "font": font, "size": 8}},
            {"id": "to", "position": {"x": 1, "y": 5}, "size": {"width": 30, "height": 4},
             "kind": {"type": "text", "content": "Till {{ name }}", "font": font, "size": 8}},
            {"id": "turned", "position": {"x": 32, "y": 1}, "size": {"width": 5, "height": 8},
             "kind": {"type": "text", "content": "{{ name }} {{ code }}", "font": font,
                      "size": {"mode": "fit_box", "max": 8}, "rotation": 90}},
            {"id": "ean", "position": {"x": 40, "y": 1}, "size": {"width": 8, "height": 8},
             "kind": {"type": "barcode", "symbology": "ean13", "data": "{{ code }}"}},
            {"id": "qr", "position": {"x": 50, "y": 1}, "size": {"width": 8, "height": 8},
             "kind": {"type": "qr", "data": "{{ name }}"}},
            {"id": "icon", "position": {"x": 60, "y": 1}, "size": {"width": 8, "height": 8},
             "kind": {"type": "image", "asset": "assets/{{ name }}.svg"}}
        ]
    }))
    .unwrap()
}

fn required_tape() -> Template {
    required_fields(
        json!({"type": "tape", "size": 12, "printable": {"size": 9.87},
        "length": 80, "system": {"type": "brother_ptouch"}}),
    )
}

fn required_page() -> Template {
    required_fields(
        json!({"type": "page", "width": 90, "height": 40, "resolution": 150,
        "margins": {"left": 3, "right": 3, "top": 3, "bottom": 3}}),
    )
}

/// Returns the scenes of the tape and the page with `data` bound.
fn required_scenes(data: Value) -> [LabelScene; 2] {
    let data: Map<String, Value> = serde_json::from_value(data).unwrap();
    let tape = required_tape();
    let profile = tape.reference_profile().unwrap();
    let (mut r, res) = (renderer(), resources());
    [
        r.scene(&tape, &data, &profile, &res).unwrap(),
        r.scene(
            &required_page(),
            &data,
            RenderTarget::Page { dpi: 150 },
            &res,
        )
        .unwrap(),
    ]
}

#[test]
fn missing_values_leave_stand_ins_and_one_issue_each() {
    for label in required_scenes(json!({})) {
        let issues: Vec<(Option<&str>, String)> = label
            .issues
            .iter()
            .map(|i| (i.element_id.as_deref(), i.to_string()))
            .collect();
        let one = |f: &str| format!("[render error]: Missing value for required field `{f}`");
        assert_eq!(
            issues,
            [
                (Some("to"), one("name")),
                (
                    Some("turned"),
                    "[render error]: Missing values for required fields `name`, `code`".to_owned()
                ),
                (Some("ean"), one("code")),
                (Some("qr"), one("name")),
                (Some("icon"), one("name")),
                (None, one("spare")),
            ]
        );
        for g in label.scene.groups() {
            let GroupContent::Incomplete { missing, stand_in } = g.content() else {
                assert_eq!(g.element_id(), "plain");
                continue;
            };
            let text = matches!(g.element_id(), "to" | "turned");
            assert_eq!(!stand_in.is_empty(), text, "{}", g.element_id());
            assert!(!missing.is_empty());
        }
        assert_eq!(label.scene.groups().len(), 6);
        assert_eq!(label.facts.len(), 3, "facts of text only");
    }
}

#[test]
fn scenes_with_stand_ins_do_not_print() {
    let error = RenderError::MissingValue {
        fields: vec!["name".into(), "code".into()],
    };
    let paper = pdf::Paper {
        width_mm: 40.0,
        height_mm: 90.0,
    };
    let [tape, page] = required_scenes(json!({"code": " "}));
    let mut r = Rasterizer::new();
    assert_eq!(tape.scene.bitmap(&mut r).unwrap_err(), error);
    assert_eq!(page.scene.bitmap(&mut r).unwrap_err(), error);
    assert_eq!(pdf::write(&[page.scene], paper).unwrap_err(), error);
    let t = required_tape();
    let rendered = renderer().render(
        &t,
        &Map::new(),
        &t.reference_profile().unwrap(),
        &resources(),
    );
    assert_eq!(rendered.unwrap_err(), error);

    let [tape, page] = required_scenes(json!({"name": "arrow", "code": "590123412345"}));
    assert!(tape.scene.bitmap(&mut r).is_ok());
    assert!(pdf::write(&[page.scene], paper).is_ok());
}

/// Returns the preview pixels of `window`.
fn preview_of(label: &LabelScene, scale: f64, w: PixelRect, mode: PreviewMode) -> RgbaImage {
    let scale = RasterScale::new(scale).unwrap();
    label
        .scene
        .preview(&mut Rasterizer::new(), scale, w, mode)
        .unwrap()
}

fn whole(label: &LabelScene, scale: f64) -> PixelRect {
    let (w, h) = label.scene.preview_size(RasterScale::new(scale).unwrap());
    window(0, 0, w as usize, h as usize)
}

/// Every box with a missing value has a closed frame and a tinted inside,
/// rotated elements included; the rest of the image stays the same.
#[test]
fn previews_highlight_missing_values() {
    const FRAME: image::Rgba<u8> = image::Rgba([220, 20, 40, 255]);
    for label in required_scenes(json!({})) {
        let (canvas_w, canvas_h) = label.scene.size_dots();
        for (mode, scale, line) in [
            (PreviewMode::Smooth, 0.4, 1),
            (PreviewMode::Dots, 1.0, 1),
            (PreviewMode::Dots, 4.0, 2),
            (PreviewMode::Smooth, 8.0, 3),
        ] {
            let full = whole(&label, scale);
            let img = preview_of(&label, scale, full, mode);
            // Tape beyond the printable band, half above and half below.
            let page = label.scene.geometry().as_page().is_some();
            let band = (canvas_h as f64 * scale).round();
            let top = if page {
                0
            } else {
                ((f64::from(img.height()) - band) / 2.0).round() as i64
            };
            let px = |dots: i64| (dots as f64 * scale).round() as i64;
            let mut inside = vec![false; (img.width() * img.height()) as usize];
            for g in label.scene.groups().iter() {
                if matches!(g.content(), GroupContent::Complete(_)) {
                    continue;
                }
                let b = g.bounds();
                assert!(b.x1 <= canvas_w as i64 && b.y1 <= canvas_h as i64);
                let (x0, x1) = (px(b.x0), px(b.x1));
                let (y0, y1) = (top + px(b.y0), top + px(b.y1));
                for y in y0..y1 {
                    for x in x0..x1 {
                        let frame =
                            x < x0 + line || x >= x1 - line || y < y0 + line || y >= y1 - line;
                        let p = img.get_pixel(x as u32, y as u32);
                        if frame {
                            assert_eq!(*p, FRAME, "{} {mode:?} {scale}", g.element_id());
                        } else {
                            assert!(p[0] > p[1] && *p != FRAME, "{p:?}");
                        }
                        inside[(y * i64::from(img.width()) + x) as usize] = true;
                    }
                }
            }
            for (i, p) in img.pixels().enumerate() {
                assert!(inside[i] || (p[0] == p[1] && p[1] == p[2]), "{p:?} outside");
            }
        }
    }
}

#[test]
fn highlight_windows_equal_crops() {
    for label in required_scenes(json!({})) {
        for (mode, scale) in [
            (PreviewMode::Dots, 1.0),
            (PreviewMode::Dots, 2.5),
            (PreviewMode::Smooth, 0.37),
            (PreviewMode::Smooth, 1.7),
        ] {
            let full = whole(&label, scale);
            let img = preview_of(&label, scale, full, mode);
            let (w, h) = (full.width as i64, full.height as i64);
            for y in (-5..h).step_by(29) {
                for x in (-3..w).step_by(61) {
                    let part = preview_of(&label, scale, window(x, y, 61, 29), mode);
                    for (px, py, p) in part.enumerate_pixels() {
                        let (fx, fy) = (x + i64::from(px), y + i64::from(py));
                        let expected = if fx < 0 || fy < 0 || fx >= w || fy >= h {
                            image::Rgba([0; 4])
                        } else {
                            *img.get_pixel(fx as u32, fy as u32)
                        };
                        assert_eq!(*p, expected, "{fx},{fy} {mode:?} {scale}");
                    }
                }
            }
        }
    }
}
