//! Workspace document operations: edit, undo, preview, save, fonts, validate.

use std::path::{Path, PathBuf};

use serde_json::{Map, json};
use stripsmith_app::{
    AppError, ApplyOptions, DocId, FillFromStart, ModeRequest, PreviewMode, PreviewRequest,
    PreviewScale, Row, Workspace, WorkspaceOptions, auto_mode, import_rows, read_rows,
};
use stripsmith_model::{
    AutoLayout, Cassette, Color, Command, ElementKind, Field, FontRef, FontSize, FrameProps,
    LineLayout, Point, Size, SizeRule, TextProps, WhenMissing,
};
use stripsmith_model::{Media, PageOutput};
use stripsmith_render::{PreviewOptions, SheetAllocator, SheetCell, SheetLayout};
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
        size: Size::<SizeRule>::fixed(30.0, 5.0),
        position: Some(Point::new(0.0, 0.0)),
        name: None,
        id: None,
        index: None,
        parent: None,
    }
}

fn rect() -> Command {
    Command::AddElement {
        kind: ElementKind::Frame(FrameProps::rectangle()),
        size: Size::<SizeRule>::fixed(6.0, 6.0),
        position: Some(Point::new(32.0, 0.0)),
        name: None,
        id: None,
        index: None,
        parent: None,
    }
}

#[test]
fn edit_undo_preview_save_open() {
    let dir = TempDir::new().unwrap();
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "Shelf").unwrap();
    assert_eq!(id.as_str(), "doc-1");
    assert!(!ws.list()[0].dirty);

    let out = ws
        .apply(&id, vec![text("Hello", "DejaVu Sans"), rect()])
        .unwrap();
    assert_eq!(out.new_element_ids, ["text-1", "frame-1"]);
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
    let id = ws.new_document(12.0, 180, "t").unwrap();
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
    let id = ws.new_document(12.0, 180, "t").unwrap();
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
        let id = ws.new_document(12.0, 180, "t").unwrap();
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
    edited.elements[0].position.x = 10.0;
    let mut data = Map::new();
    data.insert("name".into(), json!("Ada"));
    let label = ws.render_template(&id, &edited, &data).unwrap();
    assert!(label.issues.is_empty(), "{:?}", label.issues);
    let own = ws.render_labels(&id, &[data.clone()]).unwrap().remove(0);
    assert_ne!(label.bitmap, own.bitmap, "edited bounds render elsewhere");
    let preview = ws
        .preview_template(&id, &edited, &data, PreviewRequest::default())
        .unwrap();
    assert!(preview.issues.is_empty(), "{:?}", preview.issues);
    // Scenes rasterize outside the workspace into the same labels.
    let mut rasterizer = stripsmith_render::Rasterizer::new();
    let scene = ws.template_scene(&id, &edited, &data).unwrap();
    assert_eq!(scene.into_rendered(&mut rasterizer).unwrap(), label);
    let scenes = ws.label_scenes(&id, &[data.clone()]).unwrap();
    assert_eq!(scenes.len(), 1);
    assert_eq!(
        scenes
            .into_iter()
            .next()
            .unwrap()
            .into_rendered(&mut rasterizer)
            .unwrap(),
        own
    );
    // A missing required value builds a scene for previews.
    let partial = ws.template_scene(&id, &edited, &Map::new()).unwrap();
    assert_eq!(partial.issues.len(), 1);
    assert_eq!(partial.issues[0].code.as_str(), "missing_value");

    assert_eq!(ws.template(&id).unwrap(), &before);
    assert_eq!(ws.list()[0].revision, revision);
    assert!(!ws.list()[0].dirty);
    assert!(!ws.list()[0].can_undo);

    // It has no printed form.
    let err = ws.render_template(&id, &edited, &Map::new()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "[render error]: Missing value for required field `name`"
    );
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
    let id = ws.new_document(12.0, 180, "t").unwrap();
    ws.apply(&id, vec![text("{{ name }}", "DejaVu Sans")])
        .unwrap();
    let loaded = Cassette::laminated(9.0, Color::White, Color::Black);
    let issues = ws.validate(&id, &[], Some(&loaded)).unwrap().issues;
    let mismatch = issues
        .iter()
        .find(|i| i.code == "tape_mismatch")
        .expect("tape mismatch issue");
    assert_eq!(mismatch.source, "validation");
    assert!(mismatch.to_string().starts_with("[validation error]: "));
    // A colour difference is a warning that printing may override.
    let yellow = Cassette::laminated(12.0, Color::Yellow, Color::Black);
    let issues = ws.validate(&id, &[], Some(&yellow)).unwrap().issues;
    let attribute = issues
        .iter()
        .find(|i| i.code == "tape_attribute_mismatch")
        .expect("tape attribute mismatch issue");
    assert!(attribute.needs_tape_override());
    assert!(
        attribute
            .to_string()
            .starts_with("[validation warning]: Expected white tape, loaded yellow"),
        "{attribute}"
    );

    let rows: Vec<_> = ["Ada", "Grace"]
        .iter()
        .map(|n| json!({ "name": n }).as_object().unwrap().clone())
        .collect();
    let out = ws.validate(&id, &rows, None).unwrap();
    assert!(
        out.issues.iter().all(|i| i.code != "tape_mismatch"),
        "{:?}",
        out.issues
    );

    // An image without asset path draws nothing and reports nothing.

    ws.apply(
        &id,
        vec![Command::AddElement {
            kind: ElementKind::Image(Default::default()),
            size: Size::<SizeRule>::fixed(5.0, 5.0),
            position: Some(Point::new(40.0, 0.0)),
            name: None,
            id: None,
            index: None,
            parent: None,
        }],
    )
    .unwrap();
    let out = ws.validate(&id, &[], None).unwrap();
    assert!(
        out.issues
            .iter()
            .all(|i| i.element_id.as_deref() != Some("image-1") && i.code != "missing_asset"),
        "{:?}",
        out.issues
    );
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
    let issues = ws.validate(&id, &[], None).unwrap().issues;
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
    let doc = ws.new_document(12.0, 180, "t").unwrap();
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
                scale: PreviewScale::PerDot(0.0),
                ..PreviewRequest::default()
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
fn editor_document_cannot_close() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "gui").unwrap();
    ws.set_editor(Some(id.clone())).unwrap();
    assert_eq!(ws.editor(), Some(&id));
    assert!(ws.list()[0].pinned);
    let err = ws.close(&id).unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("[workspace error]: Cannot close `{id}`: open in the editor window")
    );
    assert!(ws.close(&DocId::from("editor")).is_err());
    ws.set_editor(None).unwrap();
    assert!(!ws.list()[0].pinned);
    let r0 = ws.revision(&id).unwrap();
    ws.apply(&id, vec![rect()]).unwrap();
    assert!(ws.revision(&id).unwrap() > r0);
    ws.close(&id).unwrap();
    assert!(ws.set_editor(Some(id)).is_err());
}

#[test]
fn editor_alias_selection_and_unknown_ids() {
    let mut ws = workspace();
    let alias = DocId::from("editor");
    assert_eq!(
        ws.template(&alias).unwrap_err().to_string(),
        "[workspace error]: No editor window"
    );
    let a = ws.new_document(12.0, 180, "a").unwrap();
    let b = ws.new_document(12.0, 180, "b").unwrap();
    ws.set_editor(Some(b.clone())).unwrap();
    assert_eq!(ws.resolve(&alias).unwrap(), b);
    ws.apply(&alias, vec![rect()]).unwrap();
    assert_eq!(ws.template(&b).unwrap().elements.len(), 1);
    assert!(ws.template(&a).unwrap().elements.is_empty());
    assert_eq!(
        ws.undo(&DocId::from("doc-9")).unwrap_err().to_string(),
        "[workspace error]: Unknown document `doc-9`, editor shows `doc-2`"
    );

    ws.set_editor_selection(vec!["frame-1".into()]);
    let list = ws.list();
    assert_eq!(list[0].selection, None);
    assert_eq!(
        list[1].selection.as_deref(),
        Some(&["frame-1".to_owned()][..])
    );
    let json = serde_json::to_value(&list).unwrap();
    assert!(json[0].get("selection").is_none());
    assert!(json[0].get("pinned").is_none());
    assert_eq!(json[1]["selection"], json!(["frame-1"]));
    assert_eq!(json[1]["pinned"], true);
    // A new editor document starts without selection.
    ws.set_editor(Some(a.clone())).unwrap();
    assert!(ws.editor_selection().is_empty());
}

#[test]
fn show_in_editor_switches_clean_documents_only() {
    let mut ws = workspace();
    let a = ws.new_document(12.0, 180, "a").unwrap();
    let b = ws.new_document(12.0, 180, "b").unwrap();
    assert_eq!(
        ws.show_in_editor(&b).unwrap_err().to_string(),
        "[workspace error]: No editor window"
    );
    ws.set_editor(Some(a.clone())).unwrap();
    ws.set_editor_selection(vec!["x".into()]);
    // Already shown: nothing changes.
    ws.show_in_editor(&DocId::from("editor")).unwrap();
    ws.show_in_editor(&a).unwrap();
    assert_eq!(ws.editor_selection(), ["x"]);
    assert!(ws.show_in_editor(&DocId::from("doc-9")).is_err());

    ws.apply(&a, vec![rect()]).unwrap();
    assert_eq!(
        ws.show_in_editor(&b).unwrap_err().to_string(),
        "[workspace error]: Editor document has unsaved changes: ask the user to save or discard them"
    );
    assert_eq!(ws.editor(), Some(&a));
    ws.undo(&a).unwrap();
    ws.show_in_editor(&b).unwrap();
    assert_eq!(ws.editor(), Some(&b));
    assert!(ws.editor_selection().is_empty());
    // The previous editor document closed.
    let ids: Vec<DocId> = ws.list().into_iter().map(|d| d.id).collect();
    assert_eq!(ids, [b]);
}

#[test]
fn labelled_apply_and_revision_conflict() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "t").unwrap();
    let labelled = |label: &str, expected| ApplyOptions {
        label: Some(label.to_owned()),
        expected_revision: expected,
        ..ApplyOptions::default()
    };
    ws.apply_with(&id, vec![rect()], labelled("AI: add box", Some(0)))
        .unwrap();
    let info = &ws.list()[0];
    assert_eq!(info.undo_label.as_deref(), Some("AI: add box"));
    assert_eq!(info.redo_label, None);
    ws.undo(&id).unwrap();
    let info = &ws.list()[0];
    assert_eq!(info.undo_label, None);
    assert_eq!(info.redo_label.as_deref(), Some("AI: add box"));
    let json = serde_json::to_value(info).unwrap();
    assert!(json.get("undo_label").is_none());
    assert_eq!(json["redo_label"], "AI: add box");
    ws.redo(&id).unwrap();

    let revision = ws.revision(&id).unwrap();
    assert_eq!(revision, 3);
    let err = ws
        .apply_with(&id, vec![rect()], labelled("AI: stale", Some(1)))
        .unwrap_err();
    assert!(matches!(
        err,
        AppError::Conflict {
            expected: 1,
            actual: 3
        }
    ));
    assert_eq!(
        err.to_string(),
        "[conflict error]: Expected revision 1, document at revision 3"
    );
    assert_eq!(ws.revision(&id).unwrap(), revision);
    assert_eq!(ws.template(&id).unwrap().elements.len(), 1);
    ws.apply_with(&id, vec![rect()], labelled("AI: second", Some(3)))
        .unwrap();
    assert_eq!(ws.list()[0].undo_label.as_deref(), Some("AI: second"));
    // Plain apply leaves the step unlabelled.
    ws.apply(&id, vec![rect()]).unwrap();
    assert_eq!(ws.list()[0].undo_label, None);
}

#[test]
fn validate_reports_facts_per_row() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "t").unwrap();
    ws.apply(
        &id,
        vec![
            Command::AddField {
                field: stripsmith_model::Field {
                    when_missing: WhenMissing::Default("Ada".into()),
                    ..stripsmith_model::Field::new("name")
                },
                index: None,
            },
            text("{{ name }}", "DejaVu Sans"),
        ],
    )
    .unwrap();
    let rows: Vec<_> = ["Ada", "Grace Brewster Murray Hopper"]
        .iter()
        .map(|n| json!({ "name": n }).as_object().unwrap().clone())
        .collect();
    let out = ws.validate(&id, &rows, None).unwrap();
    assert!(out.issues.is_empty(), "{:?}", out.issues);
    assert_eq!(out.rows.iter().map(|r| r.row).collect::<Vec<_>>(), [1, 2]);
    // Fit-to-frame text resolves per row: the longer name gets the
    // smaller size.
    let sizes: Vec<f64> = out
        .rows
        .iter()
        .map(|r| match &r.elements[0].kind {
            stripsmith_render::FactsKind::Text(t) => t.size_pt,
            other => panic!("expected text facts, got {other:?}"),
        })
        .collect();
    assert!(sizes[0] > sizes[1], "{sizes:?}");
    let json = serde_json::to_value(&out).unwrap();
    assert_eq!(json["rows"][1]["row"], 2);
    assert_eq!(json["rows"][1]["elements"][0]["type"], "text");
    assert_eq!(json["rows"][1]["elements"][0]["element_id"], "text-1");
}

#[test]
fn layout_and_preview_facts() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "t").unwrap();
    let layout = ws.layout(&id).unwrap();
    assert_eq!(layout.printable_dots, 70);
    assert_eq!(layout.resolution, 180);
    // 70 pins at 180 dpi are 9.877 mm.
    assert_eq!(layout.printable_height, 9.87);
    assert_eq!(layout.content_length, None);
    let json = serde_json::to_value(layout).unwrap();
    assert!(json.get("content_length").is_none());

    ws.apply(
        &id,
        vec![
            update_media(json!({"length": 30, "margins": {"leading": 2, "trailing": 3}})),
            text("Hi", "DejaVu Sans"),
        ],
    )
    .unwrap();
    assert_eq!(ws.layout(&id).unwrap().content_length, Some(25.0));
    let preview = ws
        .render_preview(&id, &Map::new(), PreviewRequest::default())
        .unwrap();
    assert_eq!(preview.layout, ws.layout(&id).unwrap());
    assert_eq!(preview.facts.len(), 1);
    assert_eq!(preview.facts[0].element_id, "text-1");
    assert_eq!(preview.bounds[0].element_id, "text-1");
    assert_eq!(
        preview.bounds[0].bounds,
        stripsmith_model::Bounds::new(0.0, 0.0, 30.0, 5.0)
    );

    // Label media render nowhere: the layout fails with the model's error.
    ws.apply(
        &id,
        vec![Command::SetMedia {
            media: serde_json::from_value(json!({"type": "label", "width": 50, "height": 30}))
                .unwrap(),
        }],
    )
    .unwrap();
    assert_eq!(
        ws.layout(&id).unwrap_err().to_string(),
        "[media error]: Unsupported media `label`, expected `tape`"
    );
    let err = ws
        .render_preview(&id, &Map::new(), PreviewRequest::default())
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "[media error]: Unsupported media `label`, expected `tape`"
    );

    ws.apply(
        &id,
        vec![update_media(json!(
            {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}
        ))],
    )
    .unwrap();
    // The layout and preview are those of one label: 70 × 37.125 mm.
    let preview = ws
        .render_preview(&id, &Map::new(), PreviewRequest::default())
        .unwrap();
    assert_eq!((preview.width, preview.height), (826, 438));
    assert_eq!(preview.length_mm, 37.125);
    assert_eq!(preview.layout, ws.layout(&id).unwrap());
    assert_eq!(preview.layout.content_length, Some(70.0));
    assert_eq!(preview.layout.printable_height, 37.12);
    assert_eq!(preview.layout.printable_dots, 438);
}

/// Returns a 2 × 3 label sheet of 60 × 80 mm with another value in every
/// margin and gap, turned to landscape when `turned`.
fn small_sheet(turned: bool) -> Media {
    let media: Media = serde_json::from_value(json!({
        "type": "label_sheet", "width": 60, "height": 80, "columns": 2, "rows": 3,
        "gap": {"x": 1.5, "y": 0.7}, "resolution": 150,
        "sheet_margins": {"left": 3, "right": 4, "top": 5, "bottom": 2},
        "label_margins": {"left": 1, "right": 2, "top": 1.5, "bottom": 0.5}
    }))
    .unwrap();
    if turned {
        Media::LabelSheet(media.as_label_sheet().unwrap().turned())
    } else {
        media
    }
}

fn decode(png: &[u8]) -> image::RgbaImage {
    image::load_from_memory(png).unwrap().to_rgba8()
}

/// Fills sheets from the last cell back.
struct FromEnd;

impl SheetAllocator for FromEnd {
    fn allocate(&self, labels: usize, grid: stripsmith_model::SheetGrid) -> Vec<SheetCell> {
        let mut cells = FillFromStart.allocate(labels, grid);
        for c in &mut cells {
            c.column = grid.columns.get() - 1 - c.column;
            c.row = grid.rows.get() - 1 - c.row;
        }
        cells
    }
}

/// A whole sheet shows the preview of every row at the place the allocator
/// and [`SheetLayout`] give it, and blank paper elsewhere.
#[test]
fn sheet_preview_places_every_row() {
    let names = ["Ada", "Bo", "Cleo", "Dag", "Eva", "Finn", "Gro", "Hal"];
    let rows: Vec<Row> = names
        .iter()
        .map(|n| Row::from_iter([("name".to_owned(), json!(n))]))
        .collect();
    let request = PreviewRequest {
        scale: PreviewScale::PerDot(1.0),
        mode: ModeRequest::Dots,
        overlays: false,
    };
    for turned in [false, true] {
        let media = small_sheet(turned);
        let layout = SheetLayout::new(media.as_label_sheet().unwrap(), 150).unwrap();
        let mut ws = workspace();
        let id = ws.new_document_on(media, "labels");
        ws.apply(
            &id,
            vec![
                Command::AddField {
                    field: Field::new("name"),
                    index: None,
                },
                text("{{ name }}", "DejaVu Sans"),
                rect(),
            ],
        )
        .unwrap();
        let labels: Vec<_> = rows
            .iter()
            .map(|r| decode(&ws.render_preview(&id, r, request).unwrap().png))
            .collect();
        for allocator in [&FillFromStart as &dyn SheetAllocator, &FromEnd] {
            for (i, sheet) in layout
                .compose(rows.len(), allocator)
                .unwrap()
                .iter()
                .enumerate()
            {
                let out = ws
                    .render_sheet_preview(&id, &rows, i, allocator, request)
                    .unwrap();
                assert_eq!((out.sheets, out.labels), (2, 8));
                assert_eq!(out.rows, [&[1, 2, 3, 4, 5, 6][..], &[7, 8]][i]);
                assert_eq!(out.length_mm, 80.0);
                assert_eq!(out.layout, ws.layout(&id).unwrap());
                let (w, h) = layout.sheet().size_dots();
                let mut expected =
                    image::RgbaImage::from_pixel(w as u32, h as u32, image::Rgba([255; 4]));
                for placed in &sheet.labels {
                    for (x, y, p) in labels[placed.label].enumerate_pixels() {
                        let at = placed.corner;
                        expected.put_pixel(at.x as u32 + x, at.y as u32 + y, *p);
                    }
                }
                assert!(
                    decode(&out.png) == expected,
                    "turned {turned}, sheet {}",
                    i + 1
                );
            }
        }

        // Overlays outline every cell, also those without a label.
        let overlays = PreviewRequest {
            overlays: true,
            ..request
        };
        let out = ws
            .render_sheet_preview(&id, &rows, 1, &FillFromStart, overlays)
            .unwrap();
        let img = decode(&out.png);
        let (w, h) = layout.label().size_dots();
        let grid = layout.grid();
        for row in 0..grid.rows.get() {
            for column in 0..grid.columns.get() {
                let at = layout.corner(column, row).unwrap();
                for (x, y) in [(at.x, at.y), (at.x + w - 1, at.y + h - 1)] {
                    assert_eq!(img.get_pixel(x as u32, y as u32).0, [110, 110, 110, 255]);
                }
            }
        }
    }
}

#[test]
fn sheet_preview_size_issues_and_refusals() {
    let mut ws = workspace();
    let request = PreviewRequest::default();
    let a4 = serde_json::from_value(json!(
        {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}
    ))
    .unwrap();
    let id = ws.new_document_on(a4, "labels");
    ws.apply(
        &id,
        vec![
            Command::AddField {
                field: Field {
                    when_missing: WhenMissing::Required,
                    ..Field::new("name")
                },
                index: None,
            },
            text("{{ name }}", "DejaVu Sans"),
        ],
    )
    .unwrap();
    // The long side of the sheet, not of the label, gives the size. No
    // rows show one label with field defaults.
    let out = ws
        .render_sheet_preview(&id, &[], 0, &FillFromStart, request)
        .unwrap();
    assert!((1999..=2001).contains(&out.height) && out.width < out.height);
    assert_eq!((out.sheets, out.labels), (1, 1));
    assert_eq!(out.mode, PreviewMode::Smooth);
    assert_eq!(out.issues.len(), 1);
    assert_eq!(out.issues[0].row, None);

    // Issues name the rows of the sheet drawn only.
    let mut rows = vec![Row::from_iter([("name".to_owned(), json!("a"))]); 26];
    rows[3].clear();
    rows[24].clear();
    for (sheet, row) in [(0, 4), (1, 25)] {
        let out = ws
            .render_sheet_preview(&id, &rows, sheet, &FillFromStart, request)
            .unwrap();
        let named: Vec<_> = out.issues.iter().map(|i| i.row).collect();
        assert_eq!(named, [Some(row)]);
    }
    let mut error = |id: &DocId, sheet, request| {
        ws.render_sheet_preview(id, &rows, sheet, &FillFromStart, request)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        error(&id, 2, request),
        "[workspace error]: Invalid sheet number 3, expected 1 to 2"
    );
    let scaled = |scale| PreviewRequest { scale, ..request };
    assert_eq!(
        error(&id, 0, scaled(PreviewScale::PerDot(33.0))),
        "[workspace error]: Invalid scale 33, expected above 0 and at most 32"
    );
    assert!(
        error(&id, 0, scaled(PreviewScale::PerMm(1000.0)))
            .starts_with("[workspace error]: Invalid pixels per mm 1000")
    );
    assert!(error(&id, 0, scaled(PreviewScale::PerDot(32.0))).starts_with("[render error]"));
    let tape = ws.new_document(12.0, 180, "tape").unwrap();
    assert_eq!(
        ws.render_sheet_preview(&tape, &[], 0, &FillFromStart, request)
            .unwrap_err()
            .to_string(),
        "[workspace error]: Unsupported tape media for sheet preview, expected label_sheet media"
    );
}

fn update_media(properties: serde_json::Value) -> Command {
    Command::UpdateMedia {
        properties: properties.as_object().unwrap().clone(),
    }
}

#[test]
fn tape_check_matches_print_refusals() {
    use stripsmith_app::{PrinterStateFile, TapeSource, tape_check};
    use stripsmith_model::{PT_P750W_ID, device_profile};
    use stripsmith_printer::{PrinterState, ProbeResult, ProbeSource};

    let t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
    let profile = device_profile(PT_P750W_ID).unwrap();
    let state = PrinterStateFile::default();

    // Status block: a yellow 12 mm tape refuses a white target unless the
    // print allows the mismatch.
    let mut probe = ProbeResult::new(PrinterState::Idle, ProbeSource::Snmp);
    probe.loaded_tape = Some(Cassette::laminated(12.0, Color::Yellow, Color::Black));
    probe.loaded_width_mm = Some(12.0);
    let check = tape_check(&t, &profile, Some(&probe), &state).unwrap();
    assert_eq!(check.loaded.as_ref().unwrap().source, TapeSource::Detected);
    assert!(check.refused(false));
    assert!(!check.refused(true));
    assert!(check.needs_override());
    assert_eq!(
        check.issues[0].to_string(),
        "[validation warning]: Expected white tape, loaded yellow: \
         switch to 12 mm laminated, black on white tape or allow mismatch"
    );

    // A 9 mm tape refuses even with the override.
    probe.loaded_tape = Some(Cassette::laminated(9.0, Color::Yellow, Color::Black));
    probe.loaded_width_mm = Some(9.0);
    let check = tape_check(&t, &profile, Some(&probe), &state).unwrap();
    assert!(check.refused(true));
    assert!(!check.needs_override());

    // Width only, nothing confirmed: the colours are unknown, which the
    // override accepts too.
    probe.loaded_tape = None;
    probe.loaded_width_mm = Some(12.0);
    let check = tape_check(&t, &profile, Some(&probe), &state).unwrap();
    assert!(check.refused(false));
    assert!(!check.refused(true));
    assert!(check.needs_override());
    assert_eq!(
        check.loaded.unwrap_err().to_string(),
        "[tape mismatch]: Unconfirmed tape colours for 12 mm tape: \
         run `stripsmith tape set` or allow mismatch"
    );

    // No status channel: the template's tape is assumed.
    let check = tape_check(&t, &profile, None, &state).unwrap();
    assert_eq!(check.loaded.as_ref().unwrap().source, TapeSource::Assumed);
    assert!(!check.refused(false));
    assert!(!check.needs_override());
    assert_eq!(check.warnings.len(), 1);
}

/// New ids report the roots of new subtrees, nested additions included.
#[test]
fn new_element_ids_name_subtree_roots() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "Tree").unwrap();
    ws.apply(&id, vec![rect(), text("a", "DejaVu Sans")])
        .unwrap();
    let out = ws
        .apply(
            &id,
            vec![Command::GroupElements {
                ids: vec!["frame-1".into(), "text-1".into()],
                id: None,
                name: None,
                layout: None,
                placements: Vec::new(),
            }],
        )
        .unwrap();
    assert_eq!(out.new_element_ids, ["frame-2"]);
    let out = ws
        .apply(
            &id,
            vec![Command::DuplicateElement {
                id: "frame-2".into(),
                new_id: None,
                dx: 0.0,
                dy: 0.0,
            }],
        )
        .unwrap();
    assert_eq!(out.new_element_ids, ["frame-3"]);
    let mut add = rect();
    if let Command::AddElement { parent, .. } = &mut add {
        *parent = Some("frame-2".into());
    }
    let out = ws.apply(&id, vec![add]).unwrap();
    assert_eq!(out.new_element_ids, ["frame-5"]);
}

#[test]
fn measure_labels_follow_hugged_text_per_row() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "t").unwrap();
    let mut hug = text("{{ name }}", "DejaVu Sans");
    if let Command::AddElement {
        kind: ElementKind::Text(t),
        ..
    } = &mut hug
    {
        t.size = FontSize::Fixed(12.0);
    }
    ws.apply(
        &id,
        vec![
            Command::AddField {
                field: stripsmith_model::Field::new("name"),
                index: None,
            },
            hug,
            Command::SetSize {
                id: "text-1".into(),
                size: Size::both(SizeRule::hug()),
            },
            update_media(json!({"length": {"mode": "auto", "min": 0}})),
        ],
    )
    .unwrap();
    let rows: Vec<_> = ["Ada", "Grace Hopper"]
        .iter()
        .map(|n| json!({ "name": n }).as_object().unwrap().clone())
        .collect();
    let measured = ws.measure_labels(&id, &rows).unwrap();
    let rendered = ws.render_labels(&id, &rows).unwrap();
    assert_eq!(measured.len(), 2);
    for (m, r) in measured.iter().zip(&rendered) {
        let m = m.as_ref().unwrap();
        assert_eq!(m.length, r.length_mm);
        assert_eq!(m.bounds[0].element_id, "text-1");
        assert_eq!(m.bounds, r.bounds);
        assert_eq!(m.length, 4.0 + m.bounds[0].bounds.width);
    }
    let lengths: Vec<f64> = measured
        .iter()
        .map(|m| m.as_ref().unwrap().length)
        .collect();
    assert!(lengths[0] < lengths[1] && lengths[1] < 34.0, "{lengths:?}");
    // No rows: one row of field defaults; the required field has none, and
    // its placeholder text stands in.
    let empty = ws.measure_labels(&id, &[]).unwrap();
    let empty = empty[0].as_ref().unwrap();
    assert_eq!(empty.missing, ["name"]);
    assert!(empty.length > lengths[0]);
    let scene = ws.label_scenes(&id, &[]).unwrap().remove(0);
    assert_eq!(scene.bounds, empty.bounds);
    assert_eq!(scene.scene.length_mm(), empty.length);
}

#[test]
fn validate_reports_missing_values_per_row() {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "t").unwrap();
    let add = |name: &str| Command::AddField {
        field: Field::new(name),
        index: None,
    };
    let content = text("{{ name }}", "DejaVu Sans");
    ws.apply(&id, vec![add("name"), add("spare"), content])
        .unwrap();
    let rows = [
        data_row(json!({"name": "Ada", "spare": "x"})),
        data_row(json!({"name": "  ", "spare": 1})),
        data_row(json!({"name": "Alan"})),
    ];
    let out = ws.validate(&id, &rows, None).unwrap();
    let issues: Vec<_> = out
        .issues
        .iter()
        .map(|i| (i.code.as_str(), i.element_id.as_deref(), i.to_string()))
        .collect();
    let message = |f: &str, n: u32| {
        format!("[render error]: Missing value for required field `{f}` (row {n})")
    };
    assert_eq!(
        issues,
        [
            ("missing_value", Some("text-1"), message("name", 2)),
            ("missing_value", None, message("spare", 3)),
        ]
    );
    assert_eq!(out.rows.len(), 3);
    // A saved bundle gets a thumbnail without data.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("t.strip");
    ws.save(&id, Some(&path)).unwrap();
    assert!(
        stripsmith_bundle::Bundle::load(&path)
            .unwrap()
            .thumbnail
            .is_some()
    );
}

fn example_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
}

#[test]
fn dynamic_layout_examples_measure_per_row() {
    for (name, expected_rows) in [("room-label", 3), ("asset-tag", 3)] {
        let mut ws = workspace();
        let id = ws.open(&example_path(&format!("{name}.strip"))).unwrap();
        let rows = stripsmith_app::read_rows(&example_path(&format!("{name}.csv"))).unwrap();
        assert_eq!(rows.len(), expected_rows);
        let measured = ws.measure_labels(&id, &rows).unwrap();
        let rendered = ws.render_labels(&id, &rows).unwrap();
        let lengths: Vec<f64> = measured
            .iter()
            .map(|m| m.as_ref().unwrap().length)
            .collect();
        for (l, r) in lengths.iter().zip(&rendered) {
            assert_eq!(*l, r.length_mm);
        }
        for (i, a) in lengths.iter().enumerate() {
            for b in &lengths[i + 1..] {
                assert!((a - b).abs() > 1.0, "{name}: {lengths:?}");
            }
        }
    }
}

/// Returns a document with `text-1` (30 x 5 mm) and `frame-1` (6 x 6 mm) in
/// the horizontal auto-layout frame `frame-2` with a 2 mm gap, at (3, 1).
fn grouped() -> (Workspace, DocId) {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "t").unwrap();
    ws.apply(
        &id,
        vec![
            text("Hello", "DejaVu Sans"),
            rect(),
            Command::GroupElements {
                ids: vec!["text-1".into(), "frame-1".into()],
                id: None,
                name: None,
                layout: Some(AutoLayout::Horizontal(LineLayout {
                    gap: 2.0,
                    ..LineLayout::default()
                })),
                placements: Vec::new(),
            },
            Command::MoveElement {
                id: "frame-2".into(),
                dx: 3.0,
                dy: 1.0,
            },
        ],
    )
    .unwrap();
    (ws, id)
}

fn position(ws: &Workspace, doc: &DocId, id: &str) -> Option<Point> {
    ws.template(doc).unwrap().element(id).unwrap().position()
}

/// Applies `cmd`, then checks that undo restores the template and redo the
/// result exactly.
fn apply_and_round_trip(ws: &mut Workspace, doc: &DocId, cmd: Command) {
    let before = ws.template(doc).unwrap().clone();
    ws.apply(doc, vec![cmd]).unwrap();
    let after = ws.template(doc).unwrap().clone();
    assert!(ws.undo(doc).unwrap());
    assert_eq!(ws.template(doc).unwrap(), &before);
    assert!(ws.redo(doc).unwrap());
    assert_eq!(ws.template(doc).unwrap(), &after);
}

#[test]
fn layout_off_without_placements_keeps_resolved_positions() {
    let (mut ws, doc) = grouped();
    let cmd = Command::SetLayout {
        id: "frame-2".into(),
        layout: None,
        placements: Vec::new(),
    };
    let filled = ws.complete_commands(&doc, vec![cmd.clone()], None).unwrap();
    let Command::SetLayout { placements, .. } = &filled[0] else {
        panic!("{filled:?}");
    };
    // Relative to the frame, not to the label.
    let at: Vec<(&str, Point)> = placements
        .iter()
        .map(|p| (p.id.as_str(), p.position))
        .collect();
    assert_eq!(
        at,
        [
            ("text-1", Point::new(0.0, 0.0)),
            ("frame-1", Point::new(32.0, 0.0))
        ]
    );
    apply_and_round_trip(&mut ws, &doc, cmd);
    assert_eq!(position(&ws, &doc, "frame-1"), Some(Point::new(32.0, 0.0)));
}

#[test]
fn ungroup_of_auto_frame_without_placements() {
    let (mut ws, doc) = grouped();
    apply_and_round_trip(
        &mut ws,
        &doc,
        Command::Ungroup {
            id: "frame-2".into(),
            placements: Vec::new(),
        },
    );
    assert_eq!(position(&ws, &doc, "text-1"), Some(Point::new(3.0, 1.0)));
    assert_eq!(position(&ws, &doc, "frame-1"), Some(Point::new(35.0, 1.0)));
}

#[test]
fn move_out_of_auto_frame_without_position() {
    let (mut ws, doc) = grouped();
    apply_and_round_trip(
        &mut ws,
        &doc,
        Command::MoveToParent {
            id: "frame-1".into(),
            parent: None,
            index: None,
            position: None,
            size: None,
        },
    );
    assert_eq!(position(&ws, &doc, "frame-1"), Some(Point::new(35.0, 1.0)));
}

#[test]
fn auto_layout_without_bounds_uses_the_given_row() {
    let mut ws = workspace();
    let doc = ws.new_document(12.0, 180, "t").unwrap();
    let mut name = text("{{ name }}", "DejaVu Sans");
    if let Command::AddElement { kind, .. } = &mut name
        && let ElementKind::Text(t) = kind
    {
        t.size = FontSize::Fixed(12.0);
    }
    ws.apply(
        &doc,
        vec![
            Command::AddField {
                field: stripsmith_model::Field::new("name"),
                index: None,
            },
            name,
            Command::SetSize {
                id: "text-1".into(),
                size: Size::both(SizeRule::hug()),
            },
            rect(),
        ],
    )
    .unwrap();
    let cmd = || Command::AutoLayout {
        ids: vec!["text-1".into(), "frame-1".into()],
        bounds: Vec::new(),
    };
    let width = |ws: &mut Workspace, row: Option<&stripsmith_app::Row>| {
        let filled = ws.complete_commands(&doc, vec![cmd()], row).unwrap();
        let Command::AutoLayout { bounds, .. } = &filled[0] else {
            panic!("{filled:?}");
        };
        // Only the hugging text depends on layout.
        assert_eq!(bounds.len(), 1, "{bounds:?}");
        assert_eq!(bounds[0].id, "text-1");
        bounds[0].bounds.width
    };
    // Without a row, the required field lays out as its name.
    let by_name = width(&mut ws, None);
    let row = json!({ "name": "Grace Hopper" })
        .as_object()
        .unwrap()
        .clone();
    let by_row = width(&mut ws, Some(&row));
    assert!(by_row > by_name, "{by_row} {by_name}");

    let before = ws.template(&doc).unwrap().clone();
    ws.apply_with(
        &doc,
        vec![cmd()],
        ApplyOptions {
            row: Some(row),
            ..ApplyOptions::default()
        },
    )
    .unwrap();
    assert_ne!(ws.template(&doc).unwrap(), &before);
    assert!(ws.undo(&doc).unwrap());
    assert_eq!(ws.template(&doc).unwrap(), &before);
}

/// Opens a page document of `width` × `height` mm at `resolution` dpi
/// with one text element.
fn open_page(
    ws: &mut Workspace,
    dir: &Path,
    width: f64,
    height: f64,
    resolution: u32,
    output: &str,
) -> DocId {
    let path = dir.join(format!("page-{output}-{resolution}.json"));
    let template = json!({
        "name": "Page test",
        "media": {
            "type": "page", "width": width, "height": height,
            "margins": {"left": 5, "right": 5, "top": 5, "bottom": 5},
            "resolution": resolution, "output": output
        },
        "fields": [{"name": "name", "when_missing": {"default": "Ada"}}],
        "elements": [{
            "id": "text-1",
            "position": {"x": 10.0, "y": 10.0},
            "size": {"width": 100.0, "height": 20.0},
            "kind": {"type": "text", "content": "{{ name }}", "size": {"mode": "fit_box", "max": 24.0}}
        }]
    });
    std::fs::write(&path, template.to_string()).unwrap();
    ws.open(&path).unwrap()
}

fn tape_document(ws: &mut Workspace) -> DocId {
    let id = ws.new_document(12.0, 180, "t").unwrap();
    ws.apply(&id, vec![text("Hello", "Test Sans"), rect()])
        .unwrap();
    id
}

fn pixels(png: &[u8]) -> image::RgbaImage {
    image::load_from_memory(png).unwrap().to_rgba8()
}

fn has_grey(img: &image::RgbaImage) -> bool {
    let (mut dark, mut light) = (u8::MAX, 0);
    let mut distinct = std::collections::BTreeSet::new();
    for p in img.pixels() {
        dark = dark.min(p[0]);
        light = light.max(p[0]);
        distinct.insert(p[0]);
    }
    // Dots mode has the paper and the ink value only.
    dark < light && distinct.len() > 2
}

#[test]
fn auto_mode_follows_media_and_scale() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = workspace();
    let tape = tape_document(&mut ws);
    let raster = open_page(&mut ws, dir.path(), 210.0, 297.0, 300, "raster");
    let vector = open_page(&mut ws, dir.path(), 210.0, 297.0, 600, "vector");
    let media: std::collections::BTreeMap<DocId, Media> = [&tape, &raster, &vector]
        .into_iter()
        .map(|id| (id.clone(), ws.template(id).unwrap().media.clone()))
        .collect();
    for (id, scale, expected) in [
        (&tape, 4.0, PreviewMode::Dots),
        (&tape, 1.0, PreviewMode::Dots),
        (&tape, 0.5, PreviewMode::Smooth),
        (&raster, 1.0, PreviewMode::Dots),
        (&raster, 0.57, PreviewMode::Smooth),
        (&vector, 0.28, PreviewMode::Smooth),
        (&vector, 4.0, PreviewMode::Smooth),
    ] {
        assert_eq!(auto_mode(&media[id], scale), expected, "{id} at {scale}");
    }
    assert!(matches!(
        &media[&vector],
        Media::Page(page) if page.paper.output == PageOutput::Vector
    ));
    let mut request = |id: &DocId, scale| {
        let request = PreviewRequest {
            scale: PreviewScale::PerDot(scale),
            ..PreviewRequest::default()
        };
        ws.render_preview(id, &Map::new(), request).unwrap().mode
    };
    assert_eq!(request(&tape, 4.0), PreviewMode::Dots);
    assert_eq!(request(&raster, 0.5), PreviewMode::Smooth);
    assert_eq!(request(&vector, 1.0), PreviewMode::Smooth);
    let default = ws
        .render_preview(&tape, &Map::new(), PreviewRequest::default())
        .unwrap();
    assert_eq!(default.mode, PreviewMode::Dots);
    let default = ws
        .render_preview(&raster, &Map::new(), PreviewRequest::default())
        .unwrap();
    assert_eq!(default.mode, PreviewMode::Smooth);
}

#[test]
fn dots_previews_equal_the_print_raster_previews() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = workspace();
    let tape = tape_document(&mut ws);
    let raster = open_page(&mut ws, dir.path(), 60.0, 40.0, 300, "raster");
    for (id, scale) in [(&tape, 4.0), (&tape, 0.5), (&raster, 0.5), (&raster, 1.0)] {
        for overlays in [false, true] {
            let old = ws
                .render_labels(id, &[])
                .unwrap()
                .remove(0)
                .preview(&PreviewOptions {
                    scale,
                    show_printable_area: overlays,
                    show_margins: overlays,
                    show_bounds: overlays,
                });
            let new = ws
                .render_preview(
                    id,
                    &Map::new(),
                    PreviewRequest {
                        scale: PreviewScale::PerDot(scale),
                        mode: ModeRequest::Dots,
                        overlays,
                    },
                )
                .unwrap();
            assert_eq!(new.mode, PreviewMode::Dots);
            assert_eq!(
                pixels(&new.png),
                old,
                "{id} at {scale}, overlays {overlays}"
            );
        }
    }
}

#[test]
fn smooth_previews_have_grey_levels_and_overlays() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = workspace();
    let tape = tape_document(&mut ws);
    let vector = open_page(&mut ws, dir.path(), 60.0, 40.0, 300, "vector");
    for id in [&tape, &vector] {
        let mut draw = |mode, overlays| {
            let request = PreviewRequest {
                scale: PreviewScale::PerDot(1.5),
                mode,
                overlays,
            };
            ws.render_preview(id, &Map::new(), request).unwrap()
        };
        let smooth = draw(ModeRequest::Smooth, false);
        let dots = draw(ModeRequest::Dots, false);
        assert_eq!(smooth.mode, PreviewMode::Smooth);
        assert_eq!((smooth.width, smooth.height), (dots.width, dots.height));
        assert!(has_grey(&pixels(&smooth.png)), "{id}");
        assert!(!has_grey(&pixels(&dots.png)), "{id}");

        // Overlays draw the same pixels over either look.
        let marked = draw(ModeRequest::Smooth, true);
        let marked_dots = draw(ModeRequest::Dots, true);
        let (plain, marked_img) = (pixels(&smooth.png), pixels(&marked.png));
        assert_ne!(plain, marked_img, "{id}");
        let (plain_dots, marked_dots_img) = (pixels(&dots.png), pixels(&marked_dots.png));
        let changed = |a: &image::RgbaImage, b: &image::RgbaImage| {
            a.pixels()
                .zip(b.pixels())
                .map(|(p, q)| p != q)
                .collect::<Vec<_>>()
        };
        // Overlay pixels that sit on blank paper in both looks match.
        let (smooth_changed, dots_changed) = (
            changed(&plain, &marked_img),
            changed(&plain_dots, &marked_dots_img),
        );
        assert_eq!(smooth_changed.len(), dots_changed.len());
        let on_paper = plain
            .pixels()
            .zip(plain_dots.pixels())
            .zip(marked_img.pixels().zip(marked_dots_img.pixels()))
            .filter(|((s, d), _)| s == d)
            .all(|(_, (ms, md))| ms == md);
        assert!(on_paper, "{id}");
    }
}

#[test]
fn pixels_per_mm_sets_the_image_size() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = workspace();
    let a4 = open_page(&mut ws, dir.path(), 210.0, 297.0, 600, "vector");
    let per_mm = |ws: &mut Workspace, id: &DocId, v: f32| {
        ws.render_preview(
            id,
            &Map::new(),
            PreviewRequest {
                scale: PreviewScale::PerMm(v),
                ..PreviewRequest::default()
            },
        )
    };
    let out = per_mm(&mut ws, &a4, 4.0).unwrap();
    assert_eq!((out.width, out.height), (840, 1188));
    let tape = tape_document(&mut ws);
    // 12 mm tape at 180 dpi: 4 px/mm is 0.5 px per dot at 7.087 dots/mm.
    let out = per_mm(&mut ws, &tape, 4.0).unwrap();
    assert_eq!(out.mode, PreviewMode::Smooth);
    assert!((46..=50).contains(&out.height), "{}", out.height);
}

#[test]
fn preview_scale_limits_apply_to_both_units() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = workspace();
    let a4 = open_page(&mut ws, dir.path(), 210.0, 297.0, 600, "vector");
    for scale in [
        PreviewScale::PerDot(32.5),
        PreviewScale::PerDot(f32::NAN),
        PreviewScale::PerMm(0.0),
        // Scale 32 at 600 dpi is 755.9 px/mm.
        PreviewScale::PerMm(756.0),
        PreviewScale::PerMm(-1.0),
    ] {
        let err = ws
            .render_preview(
                &a4,
                &Map::new(),
                PreviewRequest {
                    scale,
                    ..PreviewRequest::default()
                },
            )
            .unwrap_err();
        assert!(
            err.to_string().starts_with("[workspace error]: Invalid "),
            "{scale:?}: {err}"
        );
    }
    let err = ws
        .render_preview(
            &a4,
            &Map::new(),
            PreviewRequest {
                scale: PreviewScale::PerMm(755.0),
                ..PreviewRequest::default()
            },
        )
        .unwrap_err();
    // Within the scale limit, an image over the raster limit still fails.
    assert!(err.to_string().contains("Invalid raster size"), "{err}");
}

fn data_row(v: serde_json::Value) -> Row {
    serde_json::from_value(v).unwrap()
}

/// Returns a workspace with a saved document of the fields `name`
/// (default) and `dept`.
fn with_fields(dir: &TempDir) -> (Workspace, DocId) {
    let mut ws = workspace();
    let id = ws.new_document(12.0, 180, "rows").unwrap();
    let add = |name: &str, when_missing: WhenMissing| Command::AddField {
        field: Field {
            when_missing,
            ..Field::new(name)
        },
        index: None,
    };
    ws.apply(
        &id,
        vec![
            add("name", WhenMissing::Default("Ada".into())),
            add("dept", WhenMissing::Empty),
        ],
    )
    .unwrap();
    ws.save(&id, Some(&dir.path().join("rows.strip"))).unwrap();
    (ws, id)
}

#[test]
fn data_rows_are_session_data_of_the_document() {
    let dir = TempDir::new().unwrap();
    let (mut ws, id) = with_fields(&dir);
    let info = ws.list().remove(0);
    let rows = vec![
        data_row(json!({"name": "Grace", "dept": "Navy"})),
        data_row(json!({"name": "Alan"})),
    ];
    ws.edit_rows(&id, |r| {
        r.replace(rows.clone());
        r.show(1)
    })
    .unwrap();
    assert_eq!(ws.rows(&id).unwrap().rows(), rows);
    assert_eq!(ws.rows(&id).unwrap().shown(), 1);
    assert_eq!(ws.list(), [info], "no dirty flag, revision or undo step");

    // A failing edit changes nothing, also not its first steps.
    let before = ws.rows(&id).unwrap().revision();
    ws.edit_rows(&id, |r| {
        r.replace(Vec::new());
        r.show(7)
    })
    .unwrap_err();
    assert_eq!(ws.rows(&id).unwrap().rows(), rows);
    assert_eq!(ws.rows(&id).unwrap().revision(), before);

    // Each document has rows of its own; the file holds none.
    let path = dir.path().join("rows.strip");
    ws.save(&id, None).unwrap();
    let other = ws.open(&path).unwrap();
    assert_eq!(ws.rows(&other).unwrap().rows(), [Row::new()]);
    assert_eq!(ws.rows(&id).unwrap().count(), 2);
    ws.close(&id).unwrap();
    assert!(ws.rows(&id).is_err());
}

/// A file with the field labels of older versions opens unchanged; the
/// next save drops the labels.
#[test]
fn field_labels_of_older_files_do_not_mark_the_document_changed() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("old.json");
    let old = json!({
        "name": "old",
        "media": {"type": "label", "width": 50, "height": 30},
        "fields": [{"name": "room", "label": "Room"}]
    });
    std::fs::write(&path, old.to_string()).unwrap();
    let mut ws = workspace();
    let id = ws.open(&path).unwrap();
    assert!(!ws.list()[0].dirty);
    assert_eq!(ws.template(&id).unwrap().fields[0].name, "room");
    ws.save(&id, None).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["fields"][0]["name"], "room");
    assert!(saved["fields"][0].get("label").is_none());
}

#[test]
fn field_renames_move_data_row_values() {
    let dir = TempDir::new().unwrap();
    let (mut ws, id) = with_fields(&dir);
    ws.edit_rows(&id, |r| {
        r.replace(vec![data_row(json!({"name": "Grace", "dept": "Navy"}))]);
        Ok(())
    })
    .unwrap();
    ws.apply(
        &id,
        vec![Command::UpdateField {
            name: "dept".into(),
            properties: serde_json::from_value(json!({"name": "team"})).unwrap(),
        }],
    )
    .unwrap();
    let renamed = [data_row(json!({"name": "Grace", "team": "Navy"}))];
    let original = [data_row(json!({"name": "Grace", "dept": "Navy"}))];
    assert_eq!(ws.rows(&id).unwrap().rows(), renamed);
    ws.undo(&id).unwrap();
    assert_eq!(ws.rows(&id).unwrap().rows(), original);
    ws.redo(&id).unwrap();
    assert_eq!(ws.rows(&id).unwrap().rows(), renamed);

    // Values of a removed field leave the listing and return with undo.
    let revision = ws.rows(&id).unwrap().revision();
    ws.apply(
        &id,
        vec![Command::RemoveField {
            name: "team".into(),
        }],
    )
    .unwrap();
    assert_eq!(
        ws.field_rows(&id).unwrap(),
        [data_row(json!({"name": "Grace"}))]
    );
    ws.undo(&id).unwrap();
    assert_eq!(ws.field_rows(&id).unwrap(), renamed);
    assert_eq!(ws.rows(&id).unwrap().revision(), revision);
}

#[test]
fn data_rows_import_and_save_as_csv() {
    let dir = TempDir::new().unwrap();
    let (mut ws, id) = with_fields(&dir);
    let source = dir.path().join("in.csv");
    std::fs::write(&source, "dept,unused,name\nNavy,x,Grace\n,y,\n").unwrap();
    let imported = import_rows(
        &ws.template(&id).unwrap().fields,
        read_rows(&source).unwrap(),
    )
    .unwrap();
    assert_eq!(imported.ignored, ["unused"]);
    ws.edit_rows(&id, |r| {
        r.replace(imported.rows);
        Ok(())
    })
    .unwrap();
    let out = dir.path().join("out.csv");
    ws.save_rows(&id, &out).unwrap();
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "name,dept\nGrace,Navy\n,\n"
    );
}
