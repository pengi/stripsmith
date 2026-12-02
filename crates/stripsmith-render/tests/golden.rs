//! Golden preview tests. `UPDATE_GOLDEN=1 cargo test -p stripsmith-render`
//! rewrites the stored PNGs in `tests/golden/`.

use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage};
use serde_json::Map;
use stripsmith_model::{Template, device_profile};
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
    let profile = device_profile(&template.device).unwrap();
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
