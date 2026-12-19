//! Timing of scene building and rasterizing for an A4 page at 600 dpi.
//!
//! Run with:
//!
//! ```text
//! cargo test --release -p stripsmith-render --test scene_bench -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use serde_json::{Map, json};
use stripsmith_model::Template;
use stripsmith_render::pdf::{self, Paper};
use stripsmith_render::{
    MemoryResources, PixelRect, RasterScale, Rasterizer, RenderTarget, Renderer, RendererOptions,
};

const DPI: u32 = 600;
const RUNS: u32 = 5;

fn resources() -> MemoryResources {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fonts");
    let mut r = MemoryResources::default();
    for name in ["DejaVuSans.ttf", "DejaVuSans-Bold.ttf"] {
        let data = std::fs::read(format!("{dir}/{name}")).unwrap();
        r.fonts.insert(name.to_owned(), data);
    }
    r
}

/// Returns an A4 page with a heading, body text, a frame, a QR code and a
/// barcode.
fn page() -> Template {
    let body = "Stripsmith renders labels and pages.\n".repeat(12);
    serde_json::from_value(json!({
        "name": "bench",
        "media": {"type": "page", "width": 210, "height": 297},
        "elements": [
            {"id": "frame", "position": {"x": 0, "y": 0}, "size": {"width": 200, "height": 287},
             "kind": {"type": "frame", "stroke": {"width": 0.5}, "corner_radius": 4}},
            {"id": "title", "position": {"x": 10, "y": 10}, "size": {"width": 180, "height": 20},
             "kind": {"type": "text", "content": "Inventory sheet",
                      "font": {"family": "sans-serif", "weight": 700, "italic": false},
                      "size": {"mode": "fit_box", "max": 72}}},
            {"id": "body", "position": {"x": 10, "y": 40}, "size": {"width": 180, "height": 150},
             "kind": {"type": "text", "content": body, "size": 12,
                      "align": {"horizontal": "left", "vertical": "top"}}},
            {"id": "qr", "position": {"x": 10, "y": 200}, "size": {"width": 60, "height": 60},
             "kind": {"type": "qr", "data": "https://example.com/stripsmith/inventory/0042"}},
            {"id": "barcode", "position": {"x": 80, "y": 220}, "size": {"width": 110, "height": 40},
             "kind": {"type": "barcode", "data": "STRIP-0042", "symbology": "code128",
                      "show_text": true}},
            {"id": "rule", "position": {"x": 10, "y": 195}, "size": {"width": 180, "height": 1},
             "kind": {"type": "line", "direction": "horizontal", "stroke": {"width": 0.3}}}
        ]
    }))
    .unwrap()
}

/// Returns the fastest of [`RUNS`] runs of `f`.
fn best<T>(mut f: impl FnMut() -> T) -> (Duration, T) {
    let mut out = None;
    let mut fastest = Duration::MAX;
    for _ in 0..RUNS {
        let start = Instant::now();
        let v = f();
        fastest = fastest.min(start.elapsed());
        out = Some(v);
    }
    (fastest, out.unwrap())
}

#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn a4_page_at_600_dpi() {
    let t = page();
    let res = resources();
    let target = RenderTarget::Page { dpi: DPI };
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    let data = Map::new();
    let (build, label) = best(|| renderer.scene(&t, &data, target, &res).unwrap());
    assert!(label.issues.is_empty(), "{:?}", label.issues);
    let scene = &label.scene;
    let mut rasterizer = Rasterizer::new();
    let (full, cov) = best(|| {
        rasterizer
            .rasterize(scene, RasterScale::DESIGN, None)
            .unwrap()
    });
    let screen_scale = scene.scale_for_px_per_mm(4.0).unwrap();
    let (screen, small) = best(|| rasterizer.rasterize(scene, screen_scale, None).unwrap());
    let zoom_scale = scene.scale_for_px_per_mm(40.0).unwrap();
    let zoom_window = PixelRect {
        x: 4000,
        y: 8000,
        width: 1000,
        height: 1000,
    };
    let (zoom, _) = best(|| {
        rasterizer
            .rasterize(scene, zoom_scale, Some(zoom_window))
            .unwrap()
    });
    let (render, _) = best(|| renderer.render(&t, &data, target, &res).unwrap());
    let scenes = [label.scene.clone()];
    let paper = Paper {
        width_mm: 210.0,
        height_mm: 297.0,
    };
    let (pdf, document) = best(|| pdf::write(&scenes, paper).unwrap());
    eprintln!("A4 at {DPI} dpi, best of {RUNS}:");
    eprintln!("  scene build:                 {build:?}");
    eprintln!(
        "  raster at {DPI} dpi ({} x {}):  {full:?}",
        cov.width(),
        cov.height()
    );
    eprintln!(
        "  raster at 4 px/mm ({} x {}):  {screen:?}",
        small.width(),
        small.height()
    );
    eprintln!("  1000 x 1000 window at 40 px/mm: {zoom:?}");
    eprintln!("  render (build, raster, bitmap): {render:?}");
    eprintln!("  vector PDF ({} bytes): {pdf:?}", document.len());
}
