//! Workspace document operations: edit, undo, preview, save, fonts, validate.

use std::path::{Path, PathBuf};

use serde_json::{Map, json};
use stripsmith_app::{AppError, DocId, PreviewRequest, Workspace, WorkspaceOptions};
use stripsmith_model::{
    Color, Command, ElementKind, FontRef, Frame, RectProps, TapeSpec, TextProps,
};
use tempfile::TempDir;

fn fonts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts")
}

fn workspace() -> Workspace {
    Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: vec![fonts_dir()],
    })
    .unwrap()
}

fn text(content: &str, family: &str) -> Command {
    Command::AddElement {
        kind: ElementKind::Text(TextProps {
            content: content.into(),
            font: FontRef {
                family: family.into(),
                ..FontRef::default()
            },
            ..TextProps::default()
        }),
        frame: Frame::new(0.0, 0.0, 30.0, 5.0),
        name: None,
        id: None,
        index: None,
    }
}

fn rect() -> Command {
    Command::AddElement {
        kind: ElementKind::Rect(RectProps::default()),
        frame: Frame::new(32.0, 0.0, 6.0, 6.0),
        name: None,
        id: None,
        index: None,
    }
}

#[test]
fn edit_undo_preview_save_open() {
    let dir = TempDir::new().unwrap();
    let mut ws = workspace();
    let id = ws.new_document(12.0, "Shelf");
    assert_eq!(id.as_str(), "doc-1");
    assert!(!ws.list()[0].dirty);

    let out = ws
        .apply(&id, vec![text("Hello", "DejaVu Sans"), rect()])
        .unwrap();
    assert_eq!(out.new_element_ids, ["text-1", "rect-1"]);
    assert!(out.issues.is_empty(), "{:?}", out.issues);
    let info = &ws.list()[0];
    assert!(info.dirty && info.can_undo);
    let edited = ws.template(&id).unwrap().clone();

    // Both commands form one undo step.
    assert!(ws.undo(&id).unwrap());
    assert!(ws.template(&id).unwrap().elements.is_empty());
    assert!(!ws.undo(&id).unwrap());
    assert!(ws.redo(&id).unwrap());
    assert_eq!(ws.template(&id).unwrap(), &edited);

    let preview = ws
        .render_preview(&id, &Map::new(), PreviewRequest::default())
        .unwrap();
    assert!(preview.issues.is_empty(), "{:?}", preview.issues);
    let img = image::load_from_memory(&preview.png).unwrap();
    assert_eq!((img.width(), img.height()), (preview.width, preview.height));
    assert!(preview.length_mm >= 20.0);

    let path = dir.path().join("shelf.strip");
    assert_eq!(ws.save(&id, Some(&path)).unwrap(), path);
    assert!(!ws.list()[0].dirty);
    let reopened = ws.open(&path).unwrap();
    assert_eq!(reopened.as_str(), "doc-2");
    assert_eq!(ws.template(&reopened).unwrap(), &edited);
    assert_eq!(ws.list()[1].path.as_deref(), Some(path.as_path()));

    // Directory and bare JSON forms round-trip too.
    let as_dir = dir.path().join("shelf-dir");
    ws.save(&id, Some(&as_dir)).unwrap();
    assert!(as_dir.join("thumbnail.png").is_file());
    let as_json = dir.path().join("shelf.json");
    ws.save(&id, Some(&as_json)).unwrap();
    for p in [as_dir, as_json] {
        let d = ws.open(&p).unwrap();
        assert_eq!(ws.template(&d).unwrap(), &edited);
    }
    ws.close(&reopened).unwrap();
    assert_eq!(ws.list().len(), 3);
}

#[test]
fn failing_batch_changes_nothing() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, "t");
    ws.apply(&id, vec![rect()]).unwrap();
    let before = ws.template(&id).unwrap().clone();
    let revision = ws.list()[0].revision;
    let err = ws
        .apply(
            &id,
            vec![
                text("x", "DejaVu Sans"),
                Command::RemoveElement { id: "nope".into() },
            ],
        )
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[model error]: Cannot apply batch step 1: [model error]: Unknown element `nope`"
    );
    assert_eq!(ws.template(&id).unwrap(), &before);
    assert_eq!(ws.list()[0].revision, revision);
    // The failed batch left no undo step: one undo empties the template.
    assert!(ws.undo(&id).unwrap());
    assert!(!ws.list()[0].can_undo);
}

#[test]
fn embed_fonts_copies_used_faces() {
    let dir = TempDir::new().unwrap();
    let mut ws = workspace();
    let id = ws.new_document(12.0, "t");
    ws.apply(&id, vec![text("a", "DejaVu Sans"), text("b", "sans-serif")])
        .unwrap();
    let out = ws.embed_fonts(&id).unwrap();
    assert_eq!(out.embedded, ["DejaVuSans.ttf"]);
    assert!(out.skipped_restricted.is_empty());
    assert_eq!(out.unresolved, ["sans-serif"]);
    assert!(ws.list()[0].dirty);
    assert!(ws.embed_fonts(&id).unwrap().embedded.is_empty());

    let path = dir.path().join("t.strip");
    ws.save(&id, Some(&path)).unwrap();
    let bundle = stripsmith_bundle::Bundle::load(&path).unwrap();
    assert!(bundle.fonts.contains_key("fonts/DejaVuSans.ttf"));
    // Fonts cannot go into a bare JSON template.
    let err = ws.save(&id, Some(&dir.path().join("t.json"))).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("[workspace error]: Cannot save `doc-1` as bare JSON")
    );

    let fams = ws.fonts(Some("dejavu"), Some(&id)).unwrap();
    assert_eq!(fams[0].family, "DejaVu Sans");
    assert!(
        ws.fonts(Some("nothing-like-this"), None)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn render_template_uses_document_fonts_and_leaves_it_unchanged() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("embedded.strip");
    {
        let mut ws = workspace();
        let id = ws.new_document(12.0, "t");
        ws.apply(&id, vec![text("{{ name }}", "DejaVu Sans")])
            .unwrap();
        ws.apply(
            &id,
            vec![Command::AddField {
                field: stripsmith_model::Field::new("name"),
                index: None,
            }],
        )
        .unwrap();
        assert_eq!(ws.embed_fonts(&id).unwrap().embedded, ["DejaVuSans.ttf"]);
        ws.save(&id, Some(&path)).unwrap();
    }
    // No installed or workspace fonts: only the embedded face can draw.
    let mut ws = Workspace::new(WorkspaceOptions {
        system_fonts: false,
        font_dirs: Vec::new(),
    })
    .unwrap();
    let id = ws.open(&path).unwrap();
    let before = ws.template(&id).unwrap().clone();
    let revision = ws.list()[0].revision;

    let mut edited = before.clone();
    edited.elements[0].frame.x = 10.0;
    let mut data = Map::new();
    data.insert("name".into(), json!("Ada"));
    let label = ws.render_template(&id, &edited, &data).unwrap();
    assert!(label.issues.is_empty(), "{:?}", label.issues);
    let own = ws.render_labels(&id, &[data.clone()]).unwrap().remove(0);
    assert_ne!(label.bitmap, own.bitmap, "edited frame renders elsewhere");
    let preview = ws
        .preview_template(&id, &edited, &data, PreviewRequest::default())
        .unwrap();
    assert!(preview.issues.is_empty(), "{:?}", preview.issues);

    assert_eq!(ws.template(&id).unwrap(), &before);
    assert_eq!(ws.list()[0].revision, revision);
    assert!(!ws.list()[0].dirty);
    assert!(!ws.list()[0].can_undo);

    // Missing required value fails like a document render.
    let err = ws.render_template(&id, &edited, &Map::new()).unwrap_err();
    assert!(err.to_string().contains("name"), "{err}");
    let err = ws
        .render_template(&DocId::from("doc-9"), &edited, &data)
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[workspace error]: Unknown document `doc-9`"
    );

    let sample = ws
        .font_sample(Some(&id), &FontRef::default(), "DejaVu Sans", 20.0)
        .unwrap()
        .unwrap();
    assert_eq!(sample.family, "DejaVu Sans");
    assert!(
        ws.font_sample(None, &FontRef::default(), "x", 20.0)
            .unwrap()
            .is_none(),
        "no fonts without the document"
    );
}

#[test]
fn validate_reports_tape_mismatch_and_rows() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, "t");
    ws.apply(&id, vec![text("{{ name }}", "DejaVu Sans")])
        .unwrap();
    let loaded = TapeSpec::laminated(9.0, Color::White, Color::Black);
    let issues = ws.validate(&id, &[], Some(&loaded)).unwrap();
    let mismatch = issues
        .iter()
        .find(|i| i.code == "tape_mismatch")
        .expect("tape mismatch issue");
    assert_eq!(mismatch.source, "validation");
    assert!(mismatch.to_string().starts_with("[validation error]: "));

    let rows: Vec<_> = ["Ada", "Grace"]
        .iter()
        .map(|n| json!({ "name": n }).as_object().unwrap().clone())
        .collect();
    let issues = ws.validate(&id, &rows, None).unwrap();
    assert!(
        issues.iter().all(|i| i.code != "tape_mismatch"),
        "{issues:?}"
    );

    ws.apply(
        &id,
        vec![Command::AddElement {
            kind: ElementKind::Image(Default::default()),
            frame: Frame::new(40.0, 0.0, 5.0, 5.0),
            name: None,
            id: None,
            index: None,
        }],
    )
    .unwrap();
    ws.apply(
        &id,
        vec![Command::UpdateElement {
            id: "image-1".into(),
            properties: json!({ "asset": "assets/logo.png" })
                .as_object()
                .unwrap()
                .clone(),
        }],
    )
    .unwrap();
    let issues = ws.validate(&id, &[], None).unwrap();
    assert!(issues.iter().any(|i| i.code == "missing_asset"));
    ws.add_asset(&id, "assets/logo.png", Vec::new()).unwrap();
    assert!(ws.add_asset(&id, "../logo.png", Vec::new()).is_err());
}

#[test]
fn unknown_document_id() {
    let mut ws = workspace();
    let id = DocId::from("doc-7");
    let err = ws.undo(&id).unwrap_err();
    assert!(matches!(err, AppError::Workspace(_)));
    assert_eq!(
        err.to_string(),
        "[workspace error]: Unknown document `doc-7`"
    );
    assert!(ws.template(&id).is_err());
    assert!(ws.close(&id).is_err());
    let doc = ws.new_document(12.0, "t");
    assert!(
        ws.save(&doc, None)
            .unwrap_err()
            .to_string()
            .contains("Missing path for `doc-1`")
    );
    let err = ws
        .render_preview(
            &doc,
            &Map::new(),
            PreviewRequest {
                scale: 0.0,
                overlays: false,
            },
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .starts_with("[workspace error]: Invalid scale 0")
    );
}

#[test]
fn save_keeps_directory_bundle_named_strip() {
    let tmp = tempfile::tempdir().unwrap();
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../stripsmith-bundle/tests/fixtures/sample.strip");
    let dir = tmp.path().join("copy.strip");
    std::fs::create_dir(&dir).unwrap();
    for name in ["manifest.json", "template.json"] {
        std::fs::copy(src.join(name), dir.join(name)).unwrap();
    }
    let mut ws = workspace();
    let id = ws.open(&dir).unwrap();
    // Saving in place must keep the directory form instead of writing a ZIP over it.
    ws.save(&id, None).unwrap();
    assert!(dir.is_dir());
    assert!(dir.join("template.json").is_file());
}

#[test]
fn pinned_document_cannot_close() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, "gui");
    ws.set_pinned(&id, true).unwrap();
    assert!(ws.list()[0].pinned);
    let err = ws.close(&id).unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("[workspace error]: Cannot close `{id}`: open in the editor window")
    );
    ws.set_pinned(&id, false).unwrap();
    assert!(!ws.list()[0].pinned);
    let r0 = ws.revision(&id).unwrap();
    ws.apply(&id, vec![rect()]).unwrap();
    assert!(ws.revision(&id).unwrap() > r0);
    ws.close(&id).unwrap();
}

#[test]
fn tape_check_matches_print_refusals() {
    use stripsmith_app::{PrinterStateFile, TapeSource, tape_check};
    use stripsmith_model::{PT_P750W_ID, device_profile};
    use stripsmith_printer::{PrinterState, ProbeResult, ProbeSource};

    let t = stripsmith_app::new_template("t", 12.0);
    let profile = device_profile(PT_P750W_ID).unwrap();
    let state = PrinterStateFile::default();

    // Status block: a yellow 12 mm tape refuses a white target.
    let mut probe = ProbeResult::new(PrinterState::Idle, ProbeSource::Snmp);
    probe.loaded_tape = Some(TapeSpec::laminated(12.0, Color::Yellow, Color::Black));
    probe.loaded_width_mm = Some(12.0);
    let check = tape_check(&t, &profile, Some(&probe), &state);
    assert_eq!(check.loaded.as_ref().unwrap().source, TapeSource::Detected);
    assert!(check.refused());
    assert!(
        check.issues[0]
            .to_string()
            .starts_with("[validation error]: Expected white tape, loaded yellow"),
        "{}",
        check.issues[0]
    );

    // Width only, nothing confirmed: the colours are unknown.
    probe.loaded_tape = None;
    let check = tape_check(&t, &profile, Some(&probe), &state);
    assert_eq!(
        check.loaded.unwrap_err().to_string(),
        "[tape mismatch]: Unconfirmed tape colours for 12 mm tape: run `stripsmith tape set`"
    );

    // No status channel: the template's tape is assumed.
    let check = tape_check(&t, &profile, None, &state);
    assert_eq!(check.loaded.as_ref().unwrap().source, TapeSource::Assumed);
    assert!(!check.refused());
    assert_eq!(check.warnings.len(), 1);
}
