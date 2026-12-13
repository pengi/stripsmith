use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use stripsmith_bundle::{Bundle, BundleError, Limits, load_template_json};
use stripsmith_model::{Bounds, ElementKind, FrameProps};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn model_sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-model/tests/fixtures/sample.json")
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.strip")
}

/// The sample as format version 1 wrote it, with `device` in place of `dpi`.
fn v1_fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1.strip")
}

fn sample_bundle() -> Bundle {
    let mut b = Bundle::new(load_template_json(model_sample()).unwrap());
    b.add_asset("assets/logo.svg", b"<svg/>".to_vec()).unwrap();
    b.add_font("Inter.ttf", vec![0, 1, 0, 0, 9]).unwrap();
    b.extra
        .insert("scripts/hook.lua".to_owned(), b"print(1)".to_vec());
    b.thumbnail = Some(vec![0x89, b'P', b'N', b'G']);
    b
}

fn zip_bytes(b: &Bundle) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    b.write_zip(&mut out).unwrap();
    out.into_inner()
}

/// Builds a zip from (name, data) pairs, bypassing `Bundle` validation.
fn raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn manifest(version: u32) -> String {
    format!(
        r#"{{"format":"stripsmith-template","format_version":{version},"generator":"t","main":"template.json"}}"#
    )
}

fn template_json() -> Vec<u8> {
    std::fs::read(model_sample()).unwrap()
}

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn zip_round_trip() {
    let b = sample_bundle();
    let loaded = Bundle::from_zip_reader(Cursor::new(zip_bytes(&b))).unwrap();
    assert_eq!(loaded, b);
}

#[test]
fn file_round_trip_and_atomic_save() {
    let dir = tmp();
    let path = dir.path().join("a.strip");
    let b = sample_bundle();
    b.save(&path).unwrap();
    assert_eq!(Bundle::load(&path).unwrap(), b);
    // No temp files remain next to the target.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn failed_save_keeps_old_file() {
    let dir = tmp();
    let path = dir.path().join("a.strip");
    sample_bundle().save(&path).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut bad = sample_bundle();
    bad.extra.insert("../x".to_owned(), vec![]);
    assert!(bad.save(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn dir_round_trip() {
    let dir = tmp();
    let b = sample_bundle();
    b.save_dir(dir.path().join("d")).unwrap();
    assert_eq!(Bundle::load(dir.path().join("d")).unwrap(), b);
}

#[test]
fn save_dir_prunes_removed_resources() {
    let dir = tmp();
    let root = dir.path().join("d");
    let mut b = sample_bundle();
    b.save_dir(&root).unwrap();
    b.remove_asset("assets/logo.svg");
    b.remove_font("fonts/Inter.ttf");
    b.thumbnail = None;
    b.save_dir(&root).unwrap();
    assert_eq!(Bundle::load(&root).unwrap(), b);
}

#[test]
fn zip_dir_zip_is_byte_identical() {
    let dir = tmp();
    let b = sample_bundle();
    let first = zip_bytes(&b);
    let loaded = Bundle::from_zip_reader(Cursor::new(first.clone())).unwrap();
    loaded.save_dir(dir.path().join("d")).unwrap();
    let again = Bundle::load(dir.path().join("d")).unwrap();
    assert_eq!(zip_bytes(&again), first);
}

#[test]
fn output_is_deterministic() {
    let b = sample_bundle();
    assert_eq!(zip_bytes(&b), zip_bytes(&b.clone()));
}

#[test]
fn mimetype_is_first_and_stored() {
    let bytes = zip_bytes(&sample_bundle());
    let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let first = archive.by_index(0).unwrap();
    assert_eq!(first.name().unwrap(), "mimetype");
    assert_eq!(first.compression(), CompressionMethod::Stored);
}

#[test]
fn rejects_unsafe_paths() {
    for name in ["../x", "/abs", "a\\b", "a/../b", "a//b", "a\0b", "C:/x"] {
        let bytes = raw_zip(&[
            ("manifest.json", manifest(1).as_bytes()),
            ("template.json", &template_json()),
            (name, b"x"),
        ]);
        let err = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap_err();
        assert!(
            matches!(err, BundleError::InvalidPath(_)),
            "{name:?}: {err}"
        );
    }
}

#[test]
fn rejects_unsafe_paths_on_add_and_save() {
    let mut b = sample_bundle();
    assert!(b.add_asset("../assets/x.png", vec![]).is_err());
    assert!(b.add_asset("other/x.png", vec![]).is_err());
    assert!(b.add_font("a/b.ttf", vec![]).is_err());
    assert!(b.add_font("a.txt", vec![]).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_in_dir_form() {
    let dir = tmp();
    let root = dir.path().join("d");
    sample_bundle().save_dir(&root).unwrap();
    let secret = dir.path().join("secret");
    std::fs::write(&secret, b"s").unwrap();
    std::os::unix::fs::symlink(&secret, root.join("assets/link.png")).unwrap();
    let err = Bundle::load(&root).unwrap_err();
    assert!(matches!(err, BundleError::Symlink(_)), "{err}");
}

#[test]
fn missing_manifest_or_template() {
    let no_manifest = raw_zip(&[("template.json", &template_json())]);
    let err = Bundle::from_zip_reader(Cursor::new(no_manifest)).unwrap_err();
    assert!(matches!(&err, BundleError::MissingEntry(n) if n == "manifest.json"));
    let no_template = raw_zip(&[("manifest.json", manifest(1).as_bytes())]);
    let err = Bundle::from_zip_reader(Cursor::new(no_template)).unwrap_err();
    assert!(matches!(&err, BundleError::MissingEntry(n) if n == "template.json"));
}

#[test]
fn unsupported_format_version() {
    let bytes = raw_zip(&[
        ("manifest.json", manifest(4).as_bytes()),
        ("template.json", &template_json()),
    ]);
    let err = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap_err();
    assert!(matches!(
        err,
        BundleError::UnsupportedVersion { found: 4, .. }
    ));
    assert!(err.to_string().starts_with("[format error]: "));
}

#[test]
fn invalid_template_names_entry() {
    let bytes = raw_zip(&[
        ("manifest.json", manifest(1).as_bytes()),
        ("template.json", br#"{"bogus":1}"#),
    ]);
    let err = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap_err();
    assert!(err.to_string().contains("`template.json`"), "{err}");
}

#[test]
fn size_limits() {
    let bytes = zip_bytes(&sample_bundle());
    let base = Limits::default();
    let cases = [
        Limits {
            max_entries: 3,
            ..base
        },
        Limits {
            max_entry_bytes: 4,
            ..base
        },
        Limits {
            max_total_bytes: 100,
            ..base
        },
    ];
    for limits in cases {
        let err =
            Bundle::from_zip_reader_with_limits(Cursor::new(bytes.clone()), limits).unwrap_err();
        assert!(matches!(err, BundleError::LimitExceeded { .. }), "{err}");
    }
    // A compressible entry far above the limit fails without being buffered.
    let mut b = sample_bundle();
    b.extra.insert("scripts/big".to_owned(), vec![0; 1_000_000]);
    let limits = Limits {
        max_entry_bytes: 10_000,
        ..base
    };
    let err = Bundle::from_zip_reader_with_limits(Cursor::new(zip_bytes(&b)), limits).unwrap_err();
    assert!(matches!(err, BundleError::LimitExceeded { .. }), "{err}");
}

#[test]
fn size_limits_apply_to_dir_form() {
    let dir = tmp();
    sample_bundle().save_dir(dir.path()).unwrap();
    let limits = Limits {
        max_entry_bytes: 4,
        ..Limits::default()
    };
    let err = Bundle::load_with_limits(dir.path(), limits).unwrap_err();
    assert!(matches!(err, BundleError::LimitExceeded { .. }), "{err}");
}

#[test]
fn missing_and_unused_assets() {
    let mut b = Bundle::new(load_template_json(model_sample()).unwrap());
    let refs = b.missing_assets();
    b.add_asset("assets/unused.png", vec![1]).unwrap();
    assert_eq!(b.unused_assets(), vec!["assets/unused.png".to_owned()]);
    for r in &refs {
        b.add_asset(r.clone(), vec![1]).unwrap();
    }
    assert!(b.missing_assets().is_empty());
    b.remove_asset("assets/unused.png");
    assert!(b.unused_assets().is_empty());
}

#[test]
fn fonts_iterate() {
    let b = sample_bundle();
    let fonts: Vec<_> = b.font_data().collect();
    assert_eq!(fonts, vec![("fonts/Inter.ttf", &[0u8, 1, 0, 0, 9][..])]);
}

#[test]
fn bare_json_loads() {
    let t = load_template_json(model_sample()).unwrap();
    assert!(!t.elements.is_empty());
}

#[test]
fn fixture_dir_loads() {
    let b = Bundle::load(fixture_dir()).unwrap();
    assert_eq!(b.template, load_template_json(model_sample()).unwrap());
    assert!(b.assets.is_empty());
}

#[test]
fn version_1_migrates_device_to_dpi() {
    let b = Bundle::load(v1_fixture_dir()).unwrap();
    assert_eq!(b.template, load_template_json(model_sample()).unwrap());
    assert_eq!(b.template.dpi, 180);

    // Saving writes the current version without `device`.
    let dir = tmp();
    let path = dir.path().join("v3.strip");
    b.save(&path).unwrap();
    let mut zip = ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    assert_eq!(manifest["format_version"], 3);
    let template: serde_json::Value =
        serde_json::from_reader(zip.by_name("template.json").unwrap()).unwrap();
    assert_eq!(template["dpi"], 180);
    assert!(template.get("device").is_none());
    assert_eq!(Bundle::load(&path).unwrap().template, b.template);
}

/// `device` takes the resolution of its profile; an unknown or absent id
/// takes 180 dpi.
#[test]
fn version_1_device_ids() {
    let sample: serde_json::Value = serde_json::from_slice(&template_json()).unwrap();
    for (device, dpi) in [
        (Some("brother-pt-p950nw"), 360),
        (Some("brother-pt-h500"), 180),
        (Some("acme-label-9000"), 180),
        (None, 180),
    ] {
        let mut v1 = sample.clone();
        let obj = v1.as_object_mut().unwrap();
        obj.remove("dpi");
        if let Some(d) = device {
            obj.insert("device".into(), d.into());
        }
        let text = serde_json::to_vec(&v1).unwrap();
        let bytes = raw_zip(&[
            ("manifest.json", manifest(1).as_bytes()),
            ("template.json", &text),
        ]);
        let b = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap();
        assert_eq!(b.template.dpi, dpi, "{device:?}");

        // Bare JSON has no version; `device` marks version 1.
        let dir = tmp();
        let path = dir.path().join("t.json");
        std::fs::write(&path, &text).unwrap();
        assert_eq!(load_template_json(&path).unwrap().dpi, dpi, "{device:?}");
    }
}

/// Version 2 refuses `device`: only version 1 had it.
#[test]
fn version_2_rejects_device() {
    let text = String::from_utf8(template_json()).unwrap().replace(
        r#""dpi": 180,"#,
        r#""dpi": 180, "device": "brother-pt-p750w","#,
    );
    let bytes = raw_zip(&[
        ("manifest.json", manifest(2).as_bytes()),
        ("template.json", text.as_bytes()),
    ]);
    let err = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap_err();
    assert!(err.to_string().contains("device"), "{err}");
}

#[test]
fn empty_and_templated_asset_paths_are_not_missing() {
    let mut t = load_template_json(model_sample()).unwrap();
    for (i, asset) in ["", "  ", "{{ icon }}", "assets/gone.png"]
        .iter()
        .enumerate()
    {
        t.elements.push(stripsmith_model::Element::new(
            format!("image-{}", i + 10),
            Bounds::new(0.0, 0.0, 5.0, 5.0),
            stripsmith_model::ElementKind::Image(stripsmith_model::ImageProps {
                asset: (*asset).to_owned(),
                ..Default::default()
            }),
        ));
    }
    let b = Bundle::new(t);
    assert!(b.missing_assets().contains(&"assets/gone.png".to_owned()));
    assert!(
        b.missing_assets()
            .iter()
            .all(|p| !p.trim().is_empty() && !p.contains("{{"))
    );
}

/// Version 2 files hold a flat element list, which loads as a tree of
/// top-level elements unchanged.
#[test]
fn version_2_loads_as_flat_tree() {
    let bytes = raw_zip(&[
        ("manifest.json", manifest(2).as_bytes()),
        ("template.json", &template_json()),
    ]);
    let b = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap();
    assert_eq!(b.template, load_template_json(model_sample()).unwrap());
    assert!(b.template.elements.iter().all(|e| e.children.is_empty()));
    assert_eq!(b.template.walk().count(), b.template.elements.len());
}

/// A frame with children, sizing and an auto layout survives a save and
/// load, nested assets included.
#[test]
fn version_3_frame_round_trip() {
    use stripsmith_model::{
        AutoLayout, CrossAlign, Element, ImageProps, LayoutDirection, SizeMode, Sizing,
    };
    let mut t = load_template_json(model_sample()).unwrap();
    let mut image = Element::new(
        "image-1",
        Bounds::new(1.0, 1.0, 4.0, 4.0),
        ElementKind::Image(ImageProps {
            asset: "assets/nested.png".to_owned(),
            ..Default::default()
        }),
    );
    image.sizing.width.mode = SizeMode::Fill;
    let mut group = Element::new(
        "frame-1",
        Bounds::new(20.0, 0.0, 10.0, 6.0),
        ElementKind::Frame(FrameProps {
            layout: Some(AutoLayout {
                direction: LayoutDirection::Vertical,
                gap_mm: 1.5,
                align: CrossAlign::Center,
                ..Default::default()
            }),
            stroke_mm: 0.2,
            ..Default::default()
        }),
    );
    group.sizing = Sizing::hug();
    group.children.push(image);
    t.elements.push(group);
    let b = Bundle::new(t);
    assert_eq!(b.missing_assets(), ["assets/nested.png"]);

    let dir = tmp();
    let path = dir.path().join("group.strip");
    b.save(&path).unwrap();
    let mut zip = ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    assert_eq!(manifest["format_version"], 3);
    let template: serde_json::Value =
        serde_json::from_reader(zip.by_name("template.json").unwrap()).unwrap();
    let group = &template["elements"][3];
    assert_eq!(group["kind"]["type"], "frame");
    assert_eq!(group["bounds"]["w"], 10.0);
    assert_eq!(group["kind"]["layout"]["direction"], "vertical");
    assert_eq!(group["sizing"]["width"]["mode"], "hug");
    assert_eq!(group["children"][0]["sizing"]["width"]["mode"], "fill");
    assert!(group["children"][0]["sizing"].get("height").is_none());
    assert!(template["elements"][0].get("children").is_none());
    assert!(template["elements"][0].get("sizing").is_none());
    assert_eq!(Bundle::load(&path).unwrap().template, b.template);
}

/// Files saved during the development of version 3 name the element
/// geometry `frame` and have `group` and `rect` kinds; loading renames the
/// key to `bounds` and both kinds to `frame` at every depth, keeping ids,
/// and saving writes the new names.
#[test]
fn version_3_frame_key_loads_as_bounds() {
    let text = br#"{"name": "dev", "tape": {"width_mm": 12}, "dpi": 180,
        "elements": [{"id": "group-1", "frame": {"x": 2, "y": 1, "w": 20, "h": 6},
            "kind": {"type": "group", "layout": {"gap_mm": 1}},
            "children": [{"id": "text-1", "frame": {"x": 1, "y": 1, "w": 8, "h": 4},
                "kind": {"type": "text", "content": "A"}},
              {"id": "rect-1", "frame": {"x": 10, "y": 1, "w": 4, "h": 4},
                "kind": {"type": "rect", "fill": true}}]}]}"#;
    let bytes = raw_zip(&[
        ("manifest.json", manifest(3).as_bytes()),
        ("template.json", text),
    ]);
    let b = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap();
    let group = &b.template.elements[0];
    assert_eq!(group.bounds, Bounds::new(2.0, 1.0, 20.0, 6.0));
    assert_eq!(group.children[0].bounds, Bounds::new(1.0, 1.0, 8.0, 4.0));
    let ElementKind::Frame(f) = &group.kind else {
        panic!("expected frame, got {:?}", group.kind);
    };
    assert_eq!((f.stroke_mm, f.layout.as_ref().unwrap().gap_mm), (0.0, 1.0));
    let rect = &group.children[1];
    assert_eq!(rect.id, "rect-1");
    assert_eq!(
        rect.kind,
        ElementKind::Frame(FrameProps {
            stroke_mm: 0.3,
            fill: true,
            ..FrameProps::default()
        })
    );

    let saved: serde_json::Value = serde_json::from_slice(&raw_template(&b)).unwrap();
    let group = &saved["elements"][0];
    assert!(group.get("frame").is_none());
    assert_eq!(group["bounds"]["w"], 20.0);
    assert_eq!(group["kind"]["type"], "frame");
    assert_eq!(group["children"][0]["bounds"]["x"], 1.0);
    assert_eq!(group["children"][1]["kind"]["type"], "frame");
    assert_eq!(group["children"][1]["kind"]["stroke_mm"], 0.3);
}

/// Version 2 rects load as frames that look the same: the old default
/// outline of 0.3 mm where none was given, an explicit one kept, and any
/// rotation, which never showed on a rect, as `r0`.
#[test]
fn version_2_rects_load_as_frames() {
    let text = br#"{"name": "old", "tape": {"width_mm": 12}, "dpi": 180,
        "elements": [
          {"id": "rect-1", "frame": {"x": 0, "y": 0, "w": 10, "h": 5, "rotation": "r90"},
            "kind": {"type": "rect"}},
          {"id": "rect-2", "frame": {"x": 12, "y": 0, "w": 10, "h": 5},
            "kind": {"type": "rect", "stroke_mm": 0.5, "corner_radius_mm": 1}}]}"#;
    let bytes = raw_zip(&[
        ("manifest.json", manifest(2).as_bytes()),
        ("template.json", text),
    ]);
    let t = Bundle::from_zip_reader(Cursor::new(bytes))
        .unwrap()
        .template;
    assert_eq!(t.elements[0].bounds, Bounds::new(0.0, 0.0, 10.0, 5.0));
    assert_eq!(
        t.elements[0].kind,
        ElementKind::Frame(FrameProps {
            stroke_mm: 0.3,
            ..FrameProps::default()
        })
    );
    assert_eq!(
        t.elements[1].kind,
        ElementKind::Frame(FrameProps {
            stroke_mm: 0.5,
            corner_radius_mm: 1.0,
            ..FrameProps::default()
        })
    );
    assert_eq!(t.elements[1].id, "rect-2");
}

/// Returns the `template.json` a save of `b` writes.
fn raw_template(b: &Bundle) -> Vec<u8> {
    let mut zip = ZipArchive::new(Cursor::new(zip_bytes(b))).unwrap();
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut zip.by_name("template.json").unwrap(), &mut out).unwrap();
    out
}
