use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use stripsmith_bundle::{Bundle, BundleError, Limits, load_template_json};
use stripsmith_model::{
    Arrangement, AutoChild, AutoLayout, ColumnAlign, ElementKind, FrameProps, FreeChild, FreeRule,
    ImageProps, Justify, Node, Point, Size, SizeRule, Stroke, Template,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn model_sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-model/tests/fixtures/sample.json")
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.strip")
}

/// The sample as format version 1 wrote it, which this version refuses.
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
            ("manifest.json", manifest(3).as_bytes()),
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
    let no_template = raw_zip(&[("manifest.json", manifest(3).as_bytes())]);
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
        ("manifest.json", manifest(3).as_bytes()),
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

/// Returns the sample template with `key` added to its first field.
fn template_with_field_key(key: &str) -> Vec<u8> {
    let mut value: serde_json::Value = serde_json::from_slice(&template_json()).unwrap();
    value["fields"][0][key] = "Name".into();
    serde_json::to_vec(&value).unwrap()
}

/// Loads `template` as a ZIP bundle, a directory bundle and a bare file.
fn load_all_forms(template: &[u8]) -> [Result<Template, BundleError>; 3] {
    let dir = tmp();
    let root = dir.path().join("dir.strip");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("manifest.json"), manifest(3)).unwrap();
    std::fs::write(root.join("template.json"), template).unwrap();
    let bare = dir.path().join("bare.json");
    std::fs::write(&bare, template).unwrap();
    let zip = raw_zip(&[
        ("manifest.json", manifest(3).as_bytes()),
        ("template.json", template),
    ]);
    [
        Bundle::from_zip_reader(Cursor::new(zip)).map(|b| b.template),
        Bundle::load(&root).map(|b| b.template),
        load_template_json(&bare),
    ]
}

/// Older files carry a `label` in each field: reading drops it, saving
/// does not write it, and any other unknown key stays an error.
#[test]
fn field_labels_of_older_files_are_ignored() {
    let current = load_template_json(model_sample()).unwrap();
    for loaded in load_all_forms(&template_with_field_key("label")) {
        assert_eq!(loaded.unwrap(), current);
    }
    let bytes = raw_zip(&[
        ("manifest.json", manifest(3).as_bytes()),
        ("template.json", &template_with_field_key("label")),
    ]);
    let dir = tmp();
    let b = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap();
    b.save_dir(dir.path()).unwrap();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("template.json")).unwrap()).unwrap();
    assert_eq!(saved["fields"][0]["name"], "name");
    assert!(saved["fields"][0].get("label").is_none());

    for loaded in load_all_forms(&template_with_field_key("title")) {
        let err = loaded.unwrap_err().to_string();
        assert!(err.contains("unknown field `title`"), "{err}");
    }
}

#[test]
fn fixture_dir_loads() {
    let b = Bundle::load(fixture_dir()).unwrap();
    assert_eq!(b.template, load_template_json(model_sample()).unwrap());
    assert!(b.assets.is_empty());
}

/// Version 1 and 2 files are refused at the manifest, before the template
/// parses.
#[test]
fn older_versions_are_refused() {
    let err = Bundle::load(v1_fixture_dir()).unwrap_err();
    assert!(
        matches!(
            err,
            BundleError::UnsupportedVersion {
                found: 1,
                supported: 3
            }
        ),
        "{err}"
    );
    let bytes = raw_zip(&[
        ("manifest.json", manifest(2).as_bytes()),
        ("template.json", &template_json()),
    ]);
    let err = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap_err();
    assert_eq!(
        err.to_string(),
        "[format error]: Unsupported format version 2, expected 3"
    );
}

/// A version 3 file in the earlier development shape fails on its first
/// old key, named in the message.
#[test]
fn old_shape_is_refused() {
    let text = br#"{"name": "dev", "tape": {"width_mm": 12}, "dpi": 180,
        "elements": [{"id": "text-1", "bounds": {"x": 1, "y": 1, "w": 8, "h": 4},
            "kind": {"type": "text", "content": "A"}}]}"#;
    let bytes = raw_zip(&[
        ("manifest.json", manifest(3).as_bytes()),
        ("template.json", text),
    ]);
    let err = Bundle::from_zip_reader(Cursor::new(bytes)).unwrap_err();
    let message = err.to_string();
    assert!(matches!(err, BundleError::Json { .. }), "{message}");
    assert!(message.contains("`template.json`"), "{message}");
    assert!(message.contains("unknown field `tape`"), "{message}");

    // The format 3 shape before the media object.
    let dir = tmp();
    let path = dir.path().join("old.json");
    std::fs::write(
        &path,
        br#"{"name": "dev", "resolution": 180, "tape": {"width": 12}}"#,
    )
    .unwrap();
    let err = load_template_json(&path).unwrap_err();
    assert!(
        err.to_string().contains("unknown field `resolution`"),
        "{err}"
    );
}

#[test]
fn empty_and_templated_asset_paths_are_not_missing() {
    let mut t = load_template_json(model_sample()).unwrap();
    for (i, asset) in ["", "  ", "{{ icon }}", "assets/gone.png"]
        .iter()
        .enumerate()
    {
        t.elements.push(FreeChild {
            position: Point::new(0.0, 0.0),
            size: Size::<FreeRule>::fixed(5.0, 5.0),
            node: Node::new(
                format!("image-{}", i + 10),
                ElementKind::Image(ImageProps {
                    asset: (*asset).to_owned(),
                    ..Default::default()
                }),
            ),
        });
    }
    let b = Bundle::new(t);
    assert!(b.missing_assets().contains(&"assets/gone.png".to_owned()));
    assert!(
        b.missing_assets()
            .iter()
            .all(|p| !p.trim().is_empty() && !p.contains("{{"))
    );
}

/// A frame with children, size rules and an auto layout survives a save
/// and load, nested assets included.
#[test]
fn frame_round_trip() {
    let mut t = load_template_json(model_sample()).unwrap();
    let image = AutoChild {
        size: Size {
            width: SizeRule::fill(),
            height: SizeRule::Fixed(4.0),
        },
        node: Node::new(
            "image-1",
            ElementKind::Image(ImageProps {
                asset: "assets/nested.png".to_owned(),
                ..Default::default()
            }),
        ),
    };
    let mut frame = FrameProps::container(Arrangement::Auto {
        layout: AutoLayout::column(1.5, Justify::Start, ColumnAlign::Center),
        children: vec![image],
    });
    frame.stroke = Some(Stroke::new(0.2));
    t.elements.push(FreeChild {
        position: Point::new(20.0, 0.0),
        size: Size {
            width: FreeRule::Fixed(10.0),
            height: FreeRule::hug(),
        },
        node: Node::new("frame-1", ElementKind::Frame(frame)),
    });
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
    assert_eq!(group["position"]["x"], 20.0);
    assert_eq!(group["size"]["width"], 10.0);
    assert_eq!(group["size"]["height"]["mode"], "hug");
    assert_eq!(group["kind"]["layout"]["direction"], "vertical");
    assert_eq!(group["kind"]["stroke"]["width"], 0.2);
    let child = &group["kind"]["children"][0];
    assert!(child.get("position").is_none());
    assert_eq!(child["size"]["width"]["mode"], "fill");
    assert_eq!(child["size"]["height"], 4.0);
    assert!(template["elements"][1]["kind"].get("children").is_none());
    assert_eq!(Bundle::load(&path).unwrap().template, b.template);
}
