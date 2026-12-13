//! Golden preview tests. `UPDATE_GOLDEN=1 cargo test -p stripsmith-render`
//! rewrites the stored PNGs in `tests/golden/`.

use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage};
use serde_json::Map;
use stripsmith_model::Template;
use stripsmith_render::{
    MemoryResources, PreviewOptions, RenderIssueCode, Renderer, RendererOptions, encode_png,
};

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn resources() -> MemoryResources {
    let fixtures = manifest().join("tests/fixtures");
    let mut r = MemoryResources::default();
    for name in ["DejaVuSans.ttf", "DejaVuSans-Bold.ttf"] {
        let data = std::fs::read(fixtures.join("fonts").join(name)).unwrap();
        r.fonts.insert(name.to_owned(), data);
    }
    for name in ["logo.svg", "arrow.svg"] {
        let data = std::fs::read(fixtures.join("assets").join(name)).unwrap();
        r.assets.insert(format!("assets/{name}"), data);
    }
    r.assets.insert(
        "assets/gradient.png".to_owned(),
        encode_png(&gradient()).unwrap(),
    );
    r
}

/// Radial grey gradient with a transparent corner; exercises dithering and
/// alpha.
fn gradient() -> RgbaImage {
    RgbaImage::from_fn(64, 64, |x, y| {
        let (dx, dy) = (f64::from(x) - 32.0, f64::from(y) - 32.0);
        let d = (dx * dx + dy * dy).sqrt() / 45.0;
        let v = (d.min(1.0) * 255.0) as u8;
        let a = if x > 52 && y < 12 { 0 } else { 255 };
        Rgba([v, v, v, a])
    })
}

fn load(path: &Path) -> Template {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn check(name: &str, template: &Template, opts: PreviewOptions) -> Vec<RenderIssueCode> {
    let profile = template.reference_profile().unwrap();
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    let label = renderer
        .render(template, &Map::new(), &profile, &resources())
        .unwrap();
    let img = label.preview(&opts);
    let golden = manifest().join("tests/golden").join(format!("{name}.png"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&golden, encode_png(&img).unwrap()).unwrap();
    } else {
        let expected = image::open(&golden)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", golden.display()))
            .to_rgba8();
        if expected != img {
            let actual = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.png"));
            std::fs::write(&actual, encode_png(&img).unwrap()).unwrap();
            panic!(
                "{name}: preview differs from {}, actual written to {}",
                golden.display(),
                actual.display()
            );
        }
    }
    for issue in &label.issues {
        eprintln!("{name}: {issue}");
    }
    label.issues.iter().map(|i| i.code).collect()
}

fn template(name: &str) -> Template {
    load(
        &manifest()
            .join("tests/fixtures/templates")
            .join(format!("{name}.json")),
    )
}

#[test]
fn golden_sample_12mm() {
    let t = load(&manifest().join("../stripsmith-model/tests/fixtures/sample.json"));
    let opts = PreviewOptions {
        scale: 4.0,
        show_printable_area: true,
        show_margins: true,
        show_bounds: false,
    };
    assert_eq!(check("sample_12mm", &t, opts), []);
}

#[test]
fn golden_elements_24mm() {
    let opts = PreviewOptions {
        scale: 3.0,
        ..PreviewOptions::default()
    };
    assert_eq!(check("elements_24mm", &template("elements_24mm"), opts), []);
}

#[test]
fn golden_rotations_12mm() {
    let codes = check(
        "rotations_12mm",
        &template("rotations_12mm"),
        PreviewOptions::default(),
    );
    assert_eq!(codes, []);
}

#[test]
fn golden_fit_text_9mm() {
    let opts = PreviewOptions {
        scale: 4.0,
        show_printable_area: true,
        show_margins: true,
        show_bounds: false,
    };
    let codes = check("fit_text_9mm", &template("fit_text_9mm"), opts);
    assert_eq!(codes, [RenderIssueCode::TextOverflow]);
}

#[test]
fn golden_issues_12mm() {
    let codes = check(
        "issues_12mm",
        &template("issues_12mm"),
        PreviewOptions::default(),
    );
    assert_eq!(
        codes,
        [
            RenderIssueCode::InvalidBarcodeData,
            RenderIssueCode::MissingAsset,
            RenderIssueCode::BarcodeTooSmall,
            RenderIssueCode::UnknownFontFamily,
        ]
    );
}

#[test]
fn bounds_overlay_outlines_empty_elements() {
    // An image without an asset draws nothing.
    let t: Template = serde_json::from_value(serde_json::json!({
        "name": "bounds",
        "media": {"type": "tape", "size": 12, "printable": {"size": 9.87}, "length": 30,
                  "system": {"type": "brother_ptouch"}},
        "elements": [{"id": "image-1", "position": {"x": 5, "y": 2},
                      "size": {"width": 6, "height": 4},
                      "kind": {"type": "image", "asset": ""}}]
    }))
    .unwrap();
    let profile = t.reference_profile().unwrap();
    let mut renderer = Renderer::new(RendererOptions {
        system_fonts: false,
    });
    let label = renderer
        .render(&t, &Map::new(), &profile, &resources())
        .unwrap();
    assert_eq!(label.bounds.len(), 1);

    let plain = label.preview(&PreviewOptions::default());
    let outlined = label.preview(&PreviewOptions {
        show_bounds: true,
        ..PreviewOptions::default()
    });
    let white = Rgba([255, 255, 255, 255]);
    assert!(plain.pixels().all(|p| *p == white), "empty label");
    // Bounds edges at x = (2 + 5) mm and (2 + 11) mm along the tape.
    let px = |mm: f64| (mm * 180.0 / 25.4 * 4.0).round() as u32;
    let changed: Vec<(u32, u32)> = outlined
        .enumerate_pixels()
        .filter(|(_, _, p)| **p != white)
        .map(|(x, y, _)| (x, y))
        .collect();
    assert!(!changed.is_empty());
    let xs = changed.iter().map(|c| c.0);
    assert_eq!(xs.clone().min(), Some(px(7.0)));
    assert_eq!(xs.max(), Some(px(13.0) - 1));
    let pixel = outlined.get_pixel(px(9.0), changed[0].1);
    assert!(
        pixel[1] > pixel[0] && pixel[1] > pixel[2],
        "green: {pixel:?}"
    );
}
