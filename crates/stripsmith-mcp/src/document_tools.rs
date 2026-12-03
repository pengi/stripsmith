//! Document, editing, asset, font and output tools.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use stripsmith_app::{AppError, PreviewRequest, Row};
use stripsmith_model::{Command, TapeSpec, Template, command_schema, template_schema};

use crate::StripsmithServer;
use crate::util::{Res, ToolError, confine, json_content, reply, reply_blocks};

#[derive(Deserialize, schemars::JsonSchema)]
pub struct OpenParams {
    /// Path of a `.strip` file, a bundle directory or a bare `.json` template.
    path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NewParams {
    /// Tape width in mm: 3.5, 6, 9, 12, 18, 24 or 36.
    tape_width_mm: f64,
    /// Template name; defaults to `untitled`.
    name: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SaveParams {
    /// Document id.
    doc: String,
    /// Target path. `.strip` writes a ZIP bundle, `.json` a bare template
    /// (only without assets or fonts), anything else a bundle directory.
    /// Defaults to the path the document was opened from or saved to.
    path: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct DocParams {
    /// Document id.
    doc: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ListTemplatesParams {
    /// Directory to list; not recursive.
    dir: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SchemaParams {
    /// `template` for the template file format, `command` for the commands
    /// of `apply_commands`.
    which: SchemaKind,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SchemaKind {
    Template,
    Command,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ApplyParams {
    /// Document id.
    doc: String,
    /// Commands applied in order as one undo step. All or nothing: if one
    /// fails, the template stays unchanged.
    commands: Vec<Command>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct AddAssetParams {
    /// Document id.
    doc: String,
    /// Path inside the bundle, `assets/<name>`, e.g. `assets/logo.png`.
    /// Image elements refer to it by this path.
    bundle_path: String,
    /// Local image file (PNG, JPEG, SVG) to read.
    file: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct FontsParams {
    /// Keeps families whose name contains this text, ignoring case.
    search: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TapeProductsParams {
    /// Keeps products whose code or description contains this text,
    /// ignoring case (e.g. `tze-2`, `heat-shrink`, `yellow`).
    search: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PreviewParams {
    /// Document id.
    doc: String,
    /// Values for the template's fields, `{field: value}`. Fields without
    /// a value use their default.
    data: Option<Map<String, Value>>,
    /// Preview pixels per printer dot, above 0 and at most 32; default 4.
    scale: Option<f32>,
    /// Outline the printable area and mark the margins; default false.
    overlays: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ValidateParams {
    /// Document id.
    doc: String,
    /// Data rows, one label each, `[{field: value}]`. Without rows, one
    /// row of field defaults is checked.
    data: Option<Vec<Row>>,
    /// Loaded tape to check the template against: `width_mm`, `media`,
    /// `tape_color`, `text_color`.
    tape: Option<TapeSpec>,
}

/// Summarises a template for `open_template`.
fn summary(t: &Template) -> Value {
    json!({
        "name": t.name,
        "tape": t.tape,
        "length": t.length,
        "fields": t.fields.iter().map(|f| json!({
            "name": f.name, "default": f.default, "required": f.required,
        })).collect::<Vec<_>>(),
        "elements": t.elements.iter().map(|e| json!({
            "id": e.id, "type": e.kind.type_name(), "name": e.name,
        })).collect::<Vec<_>>(),
    })
}

/// Classifies a directory entry as a template, if it is one.
fn template_kind(path: &Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    if path.is_dir() {
        path.join("manifest.json").is_file().then_some("bundle")
    } else {
        match ext.as_deref() {
            Some("strip") => Some("strip"),
            Some("json") => Some("json"),
            _ => None,
        }
    }
}

#[tool_router(router = document_router, vis = "pub(crate)")]
impl StripsmithServer {
    #[tool(
        description = "Opens a label template and returns its document id plus a summary (name, tape, length, fields, element ids and types). Accepts a .strip file, a bundle directory or a bare .json template.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn open_template(&self, Parameters(p): Parameters<OpenParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let path = confine(self.options.root.as_deref(), &p.path)?;
            let mut ws = self.lock();
            let id = ws.open(&path)?;
            let summary = summary(ws.template(&id)?);
            Ok(json!({ "doc": id, "summary": summary }))
        })())
    }

    #[tool(
        description = "Creates an empty, unsaved template for laminated tape of the given width and returns its document id. Add content with apply_commands.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn new_template(&self, Parameters(p): Parameters<NewParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            if !(p.tape_width_mm > 0.0 && p.tape_width_mm.is_finite()) {
                return Err(ToolError::Mcp(format!(
                    "Invalid tape_width_mm {}, expected above 0",
                    p.tape_width_mm
                )));
            }
            let id = self
                .lock()
                .new_document(p.tape_width_mm, p.name.as_deref().unwrap_or("untitled"));
            Ok(json!({ "doc": id }))
        })())
    }

    #[tool(
        description = "Saves a document. Without `path` it writes to the path the document was opened from or last saved to. `.strip` writes a ZIP bundle, `.json` a bare template (only without assets or fonts), any other path a bundle directory. Returns the path written.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    fn save_template(&self, Parameters(p): Parameters<SaveParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let path = p
                .path
                .as_deref()
                .map(|s| confine(self.options.root.as_deref(), s))
                .transpose()?;
            let written = self.lock().save(&Self::doc_id(&p.doc), path.as_deref())?;
            Ok(json!({ "path": written.display().to_string() }))
        })())
    }

    #[tool(
        description = "Closes a document and discards unsaved changes.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    fn close_template(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            self.lock().close(&Self::doc_id(&p.doc))?;
            Ok(json!({ "closed": p.doc }))
        })())
    }

    #[tool(
        description = "Lists open documents with id, name, path, dirty flag, revision and undo/redo availability.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn list_documents(&self) -> CallToolResult {
        reply(Ok::<_, ToolError>(self.lock().list()))
    }

    #[tool(
        description = "Lists templates in a directory (not recursive): .strip files, bundle directories with a manifest.json, and .json templates. Returns path and kind (`strip`, `bundle`, `json`).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn list_templates(&self, Parameters(p): Parameters<ListTemplatesParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let dir = confine(self.options.root.as_deref(), &p.dir)?;
            let entries = std::fs::read_dir(&dir).map_err(|e| AppError::io(&dir, e))?;
            let mut found: Vec<(String, &'static str)> = entries
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let path = e.path();
                    template_kind(&path).map(|k| (path.display().to_string(), k))
                })
                .collect();
            found.sort();
            Ok(found
                .into_iter()
                .map(|(path, kind)| json!({ "path": path, "kind": kind }))
                .collect::<Vec<_>>())
        })())
    }

    #[tool(
        description = "Returns the document's template as JSON, in the file format described by get_schema `template`.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn get_template(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let ws = self.lock();
            Ok(ws.template(&Self::doc_id(&p.doc))?.clone())
        })())
    }

    #[tool(
        description = "Returns a JSON Schema: `template` for the template file format, `command` for the commands accepted by apply_commands.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn get_schema(&self, Parameters(p): Parameters<SchemaParams>) -> CallToolResult {
        reply(Ok::<_, ToolError>(match p.which {
            SchemaKind::Template => template_schema(),
            SchemaKind::Command => command_schema(),
        }))
    }

    #[tool(
        description = "Applies commands to a document as one undo step; all or nothing. Returns new_element_ids, validation issues and the new revision. Each command is an object with an `op`. Examples: \
{\"op\":\"add_element\",\"kind\":{\"type\":\"text\",\"content\":\"Hello {{ name }}\",\"size\":{\"mode\":\"points\",\"pt\":14}},\"frame\":{\"x\":0,\"y\":0,\"w\":30,\"h\":8}} \
adds a text element (kinds: text, barcode, qr, image, rect, line; `{{ field }}` placeholders need an add_field command); \
{\"op\":\"set_frame\",\"id\":\"text-1\",\"frame\":{\"x\":2,\"y\":1,\"w\":40,\"h\":6,\"rotation\":\"r0\"}} \
moves and resizes an element (mm; x along the tape, y across); \
{\"op\":\"update_element\",\"id\":\"text-1\",\"properties\":{\"content\":\"New\",\"align_h\":\"center\"}} \
merges a JSON merge patch into the element's properties (null resets a key). Other ops: remove_element, move_element, add_field, set_tape, set_length, set_margins and more; see get_schema `command`.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn apply_commands(&self, Parameters(p): Parameters<ApplyParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let id = Self::doc_id(&p.doc);
            let mut ws = self.lock();
            let outcome = ws.apply(&id, p.commands)?;
            let revision = ws.document(&id)?.document.revision();
            Ok(json!({
                "new_element_ids": outcome.new_element_ids,
                "issues": outcome.issues,
                "revision": revision,
            }))
        })())
    }

    #[tool(
        description = "Reverts the last undo step of a document. Returns `changed` (false when there was nothing to undo).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn undo(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let changed = self.lock().undo(&Self::doc_id(&p.doc))?;
            Ok(json!({ "changed": changed }))
        })())
    }

    #[tool(
        description = "Re-applies the last undone step of a document. Returns `changed` (false when there was nothing to redo).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn redo(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let changed = self.lock().redo(&Self::doc_id(&p.doc))?;
            Ok(json!({ "changed": changed }))
        })())
    }

    #[tool(
        description = "Copies a local image file into the document under `bundle_path` (`assets/<name>`), replacing an asset of that path. Image elements refer to the asset by `bundle_path`. Not an undo step.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn add_asset(&self, Parameters(p): Parameters<AddAssetParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let file = confine(self.options.root.as_deref(), &p.file)?;
            let bytes = std::fs::read(&file).map_err(|e| AppError::io(&file, e))?;
            let size = bytes.len();
            self.lock()
                .add_asset(&Self::doc_id(&p.doc), &p.bundle_path, bytes)?;
            Ok(json!({ "bundle_path": p.bundle_path, "bytes": size }))
        })())
    }

    #[tool(
        description = "Lists available font families with their faces (weight, italic, whether embedding is allowed). Use a family name in a text element's `font.family`.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn list_fonts(&self, Parameters(p): Parameters<FontsParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let families = self.lock().fonts(p.search.as_deref(), None)?;
            Ok(families
                .into_iter()
                .map(|f| {
                    json!({
                        "family": f.family,
                        "faces": f.faces.iter().map(|face| json!({
                            "weight": face.weight,
                            "italic": face.italic,
                            "embeddable": face.embedding.allows_embedding(),
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect::<Vec<_>>())
        })())
    }

    #[tool(
        description = "Lists tape products by order code (built-in P-touch tape list plus the user's tapes.toml): code, family, width_mm, media, tape_color, text_color, variant (strong_adhesive, security), length_m. Search matches code, width, media and colours. Use a product's values as a template's target tape. Does not contact the printer.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn list_tape_products(&self, Parameters(p): Parameters<TapeProductsParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            Ok(stripsmith_app::list_tapes(p.search.as_deref())?)
        })())
    }

    #[tool(
        description = "Copies the font files of the faces the document's text elements use into the document, so it prints the same on other computers. Returns embedded files, families skipped because their licence forbids embedding, and unresolved families. Not an undo step.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn embed_fonts(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            Ok(self.lock().embed_fonts(&Self::doc_id(&p.doc))?)
        })())
    }

    #[tool(
        description = "Renders the label as a PNG image (image content) and returns, as text, its length_mm, pixel size and render issues (e.g. text that does not fit). `data` binds template fields. Look at the image after edits.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn render_preview(&self, Parameters(p): Parameters<PreviewParams>) -> CallToolResult {
        reply_blocks((|| -> Res<_> {
            let defaults = PreviewRequest::default();
            let request = PreviewRequest {
                scale: p.scale.unwrap_or(defaults.scale),
                overlays: p.overlays.unwrap_or(defaults.overlays),
            };
            let data = p.data.unwrap_or_default();
            let out = self
                .lock()
                .render_preview(&Self::doc_id(&p.doc), &data, request)?;
            let text = json_content(&json!({
                "length_mm": out.length_mm,
                "width_px": out.width,
                "height_px": out.height,
                "issues": out.issues,
            }))?;
            Ok(vec![
                ContentBlock::image(STANDARD.encode(&out.png), "image/png"),
                text,
            ])
        })())
    }

    #[tool(
        description = "Checks a document: template validation against the device and optional loaded `tape`, missing assets, and a render of each data row. Returns issues with severity, code, element id and row.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    fn validate(&self, Parameters(p): Parameters<ValidateParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let rows = p.data.unwrap_or_default();
            Ok(self
                .lock()
                .validate(&Self::doc_id(&p.doc), &rows, p.tape.as_ref())?
                .issues)
        })())
    }
}
