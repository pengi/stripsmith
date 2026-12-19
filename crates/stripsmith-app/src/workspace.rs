//! Open documents for interactive front ends (MCP server, GUI).
//!
//! A [`Workspace`] holds documents by [`DocId`], one shared [`Renderer`]
//! and the extra font files of the front end. Every operation addresses a
//! document by id, so the MCP server and the GUI drive the same API. A host
//! editor window (the GUI) registers the document it shows as the editor
//! document; the id [`EDITOR_ALIAS`] names it in every operation.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use stripsmith_bundle::{Bundle, load_template_json};
use stripsmith_model::{
    Axis, Cassette, Command, DeviceProfile, Document, ElementKind, FontRef, Media, Template,
    format_mm, mm_to_dots,
};
use stripsmith_printer::PageCapabilities;
use stripsmith_render::{
    ElementBounds, ElementFacts, FontFamilyInfo, FontSample, LabelScene, MeasuredLabel,
    MemoryResources, Overlays, PreviewMode, RasterScale, Rasterizer, RenderedLabel, Renderer,
    RendererOptions, Resources, SheetAllocator, encode_png,
};

use crate::check::{ValidateOutcome, check_template_rows};
use crate::complete::complete_commands;
use crate::data::{Row, write_csv};
use crate::error::{AppError, Failure, Result};
use crate::issue::{Issue, row_tag};
use crate::load::{
    DesignTarget, missing_assets, new_template, read_font_dirs, template_profile, template_target,
};
use crate::paper::{PaperFromPrinter, paper_from_printer};
use crate::preview::{PreviewRequest, PreviewSheets, draw_preview};
use crate::printing::{self, PrintInput, PrintOptions, PrintOutcome};
use crate::reference_sheet::{self, ReferenceSheetOutcome};
use crate::rows::{DataRows, field_renames};
use crate::state::write_atomic;

/// Document id that names the editor document; see [`Workspace::editor`].
pub const EDITOR_ALIAS: &str = "editor";

/// Identifier of an open document, e.g. `doc-1`. Ids are not reused within
/// a workspace.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct DocId(String);

impl DocId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DocId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for DocId {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for DocId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Template under edit with its bundle content and data rows.
#[derive(Debug, Clone)]
pub struct OpenDocument {
    /// Template with undo/redo history.
    pub document: Document,
    /// Image assets keyed by bundle path (`assets/…`) and embedded fonts
    /// keyed by file name below `fonts/`.
    pub resources: MemoryResources,
    /// File the document was opened from or last saved to.
    pub path: Option<PathBuf>,
    /// Bundle entries outside `assets/` and `fonts/` (e.g. `scripts/`);
    /// written back unchanged.
    pub extra: BTreeMap<String, Vec<u8>>,
    /// Data rows of the session; never saved with the template.
    pub rows: DataRows,
    /// Assets or fonts changed since the last save. These changes are not
    /// part of the undo history.
    resources_dirty: bool,
}

impl OpenDocument {
    fn new(template: Template) -> Self {
        Self {
            document: Document::new(template),
            resources: MemoryResources::default(),
            path: None,
            extra: BTreeMap::new(),
            rows: DataRows::default(),
            resources_dirty: false,
        }
    }

    pub fn template(&self) -> &Template {
        &self.document.template
    }

    /// Returns whether the template or its resources differ from the last
    /// save.
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty() || self.resources_dirty
    }

    /// Runs `change` on the document and moves the values of the data rows
    /// along with renamed fields.
    fn change<T>(&mut self, change: impl FnOnce(&mut Document) -> Result<T>) -> Result<T> {
        let before = self.document.template.fields.clone();
        let out = change(&mut self.document)?;
        for (old, new) in field_renames(&before, &self.document.template.fields) {
            self.rows.rename_column(&old, &new);
        }
        Ok(out)
    }

    /// Returns asset paths the template references but the document lacks.
    pub fn missing_assets(&self) -> Vec<String> {
        missing_assets(&self.document.template, &self.resources.assets)
    }
}

/// Summary of an open document for listings.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct DocumentInfo {
    pub id: DocId,
    pub name: String,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    /// Increases on every change, undo and redo; views key caches on it.
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Label of the step undo reverts next, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_label: Option<String>,
    /// Label of the step redo restores next, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redo_label: Option<String>,
    /// Media the template is designed for.
    pub media: Media,
    /// The editor document, shown in the host editor window (the GUI); the
    /// user sees changes live, and the document cannot be closed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Element ids the user selected in the editor window, in selection
    /// order; only for the editor document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<Vec<String>>,
}

/// Options of [`Workspace::apply_with`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    /// Label of the undo step, shown in undo and redo menus.
    pub label: Option<String>,
    /// Refuses the change unless the document is at this revision, so a
    /// client does not overwrite edits it has not seen.
    pub expected_revision: Option<u64>,
    /// Data row whose layout fills in the layout-derived values the
    /// commands leave out (see [`crate::complete`]); absent fields take
    /// the values previews show.
    pub row: Option<Row>,
}

/// Printable area of a document's tape at the template's resolution; for
/// a page or one label of a label sheet, the area inside its margins
/// (height across, width along).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
pub struct LayoutFacts {
    /// Height of the printable area across the tape in mm: the pins at
    /// `resolution`, rounded down to 0.01 mm, so boxes ending here lie
    /// inside.
    pub printable_height: f64,
    /// Printhead pins across the printable height.
    pub printable_dots: u32,
    /// Dots per inch across the tape: the template's resolution.
    pub resolution: u32,
    /// Room for elements along a fixed-length label in mm: length minus
    /// margins. Absent for an automatic length.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_length: Option<f64>,
}

/// Result of [`Workspace::apply`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApplyOutcome {
    /// Ids of elements that did not exist before, in draw order; of a new
    /// subtree only its root.
    pub new_element_ids: Vec<String>,
    /// Model validation and missing assets after the change; rendering is
    /// left to [`Workspace::validate`] and previews.
    pub issues: Vec<Issue>,
}

/// Result of [`Workspace::embed_fonts`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EmbedOutcome {
    /// File names newly stored below `fonts/`.
    pub embedded: Vec<String>,
    /// Families whose font forbids embedding (OS/2 `fsType` restricted).
    pub skipped_restricted: Vec<String>,
    /// Families that resolve to no font file: generic families
    /// (`sans-serif`) and families neither installed nor embedded.
    pub unresolved: Vec<String>,
}

/// Result of [`Workspace::render_preview`].
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewOutcome {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Look the image was drawn in.
    pub mode: PreviewMode,
    pub length_mm: f64,
    pub issues: Vec<Issue>,
    /// Resolved sizes of text, barcode and QR elements.
    pub facts: Vec<ElementFacts>,
    /// Resolved boxes of all elements in label coordinates.
    pub bounds: Vec<ElementBounds>,
    pub layout: LayoutFacts,
}

/// Result of [`Workspace::render_sheet_preview`].
#[derive(Debug, Clone, PartialEq)]
pub struct SheetPreviewOutcome {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Look the image was drawn in.
    pub mode: PreviewMode,
    /// Length of the sheet along the feed in mm: its long side.
    pub length_mm: f64,
    /// Number of sheets the rows fill.
    pub sheets: usize,
    /// Number of labels on all sheets, one per row.
    pub labels: usize,
    /// 1-based numbers of the rows on the sheet drawn, in label order.
    pub rows: Vec<usize>,
    /// Render issues of the rows on the sheet drawn.
    pub issues: Vec<Issue>,
    /// Printable area of one label.
    pub layout: LayoutFacts,
}

/// Result of [`Workspace::use_printer_paper`].
#[derive(Debug, Clone, PartialEq)]
pub struct PrinterPaperOutcome {
    /// Paper taken and the document's media on it.
    pub taken: PaperFromPrinter,
    /// Media before the change.
    pub previous_media: Media,
    /// Issues of the document after the change; see
    /// [`ApplyOutcome::issues`].
    pub issues: Vec<Issue>,
}

impl PrinterPaperOutcome {
    /// Returns whether the document changed; without a change there is no
    /// undo step.
    pub fn changed(&self) -> bool {
        self.taken.media != self.previous_media
    }
}

/// Construction options of a [`Workspace`].
#[derive(Debug, Clone)]
pub struct WorkspaceOptions {
    /// Loads installed fonts. Tests turn this off for reproducible output.
    pub system_fonts: bool,
    /// Directories whose `.ttf`, `.otf` and `.ttc` files are available to
    /// every document, like installed fonts.
    pub font_dirs: Vec<PathBuf>,
}

impl Default for WorkspaceOptions {
    fn default() -> Self {
        Self {
            system_fonts: true,
            font_dirs: Vec::new(),
        }
    }
}

/// Open documents, the shared renderer and the front end's extra fonts.
///
/// `Workspace` is `Send` and `Sync`; operations that render take `&mut
/// self` because the renderer caches fonts and glyphs. Front ends that
/// render or print on a background thread move the workspace there or wrap
/// it in a mutex.
pub struct Workspace {
    docs: Vec<(DocId, OpenDocument)>,
    next_id: u64,
    renderer: Renderer,
    /// Rasterizes previews; keeps its glyph cache between calls.
    rasterizer: Rasterizer,
    /// Fonts of `font_dirs`, keyed by file name.
    extra_fonts: BTreeMap<String, Vec<u8>>,
    /// The renderer loads installed fonts.
    system_fonts: bool,
    /// Document shown in the host editor window; always open.
    editor: Option<DocId>,
    /// Selection in the editor window, published by the host.
    editor_selection: Vec<String>,
}

impl fmt::Debug for Workspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Workspace")
            .field(
                "docs",
                &self.docs.iter().map(|(id, _)| id).collect::<Vec<_>>(),
            )
            .field("extra_fonts", &self.extra_fonts.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// Document resources over the workspace fonts: assets come from the
/// document; fonts from both, the document's last so its files take
/// precedence on equal names.
struct Layered<'a> {
    doc: &'a MemoryResources,
    extra: &'a BTreeMap<String, Vec<u8>>,
}

impl Resources for Layered<'_> {
    fn asset(&self, path: &str) -> Option<&[u8]> {
        self.doc.asset(path)
    }

    fn fonts(&self) -> Vec<(&str, &[u8])> {
        let mut out: BTreeMap<&str, &[u8]> = self
            .extra
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        out.extend(
            self.doc
                .fonts
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_slice())),
        );
        out.into_iter().collect()
    }
}

/// Returns the template's reference profile (see
/// [`Template::reference_profile`]).
fn profile_of(template: &Template) -> Result<DeviceProfile> {
    template_profile(template).map_err(AppError::workspace)
}

/// Returns the design target of the template (see
/// [`crate::load::template_target`]).
fn target_of(template: &Template) -> Result<DesignTarget> {
    template_target(template).map_err(AppError::workspace)
}

/// Returns the printable area of the template's tape at its resolution, or
/// of a page or one label of a label sheet inside its margins. Fails for
/// other media than horizontal `brother_ptouch` tape, pages and label
/// sheets.
pub fn layout_of(template: &Template) -> Result<LayoutFacts> {
    let media = &template.media;
    if let (Some(paper), Some(width), Some(height)) =
        (media.paper(), media.canvas(Axis::X), media.canvas(Axis::Y))
    {
        let height = height.max(0.0);
        return Ok(LayoutFacts {
            printable_height: (height * 100.0).floor() / 100.0,
            printable_dots: mm_to_dots(height, paper.resolution).floor() as u32,
            resolution: paper.resolution,
            content_length: Some(width.max(0.0)),
        });
    }
    let tape = media.brother_tape()?;
    let cassette = tape.cassette();
    let profile = profile_of(template)?;
    let unsupported = || {
        AppError::workspace(format!(
            "Unsupported tape size {} mm at {} dpi",
            format_mm(cassette.size),
            tape.common.resolution
        ))
    };
    let width = profile.tape_for(&cassette).ok_or_else(unsupported)?;
    let height = profile
        .reported_height_for(&cassette)
        .ok_or_else(unsupported)?;
    Ok(LayoutFacts {
        printable_height: height,
        printable_dots: width.pin_count,
        resolution: profile.dpi_y,
        content_length: tape.fixed_content_length(),
    })
}

/// Numbers rows from 1; no rows means one empty row, so field defaults
/// apply.
fn numbered(rows: &[Row]) -> Vec<(usize, Row)> {
    if rows.is_empty() {
        return vec![(1, Row::new())];
    }
    rows.iter()
        .cloned()
        .enumerate()
        .map(|(i, r)| (i + 1, r))
        .collect()
}

fn preview_outcome(
    label: LabelScene,
    media: &Media,
    layout: LayoutFacts,
    request: PreviewRequest,
    rasterizer: &mut Rasterizer,
) -> Result<PreviewOutcome> {
    let drawn = draw_preview(&label, media, request, rasterizer)?;
    Ok(PreviewOutcome {
        png: encode_png(&drawn.image)?,
        width: drawn.image.width(),
        height: drawn.image.height(),
        mode: drawn.mode,
        length_mm: label.scene.length_mm(),
        issues: label
            .issues
            .into_iter()
            .map(|i| Issue::from_render(i, None))
            .collect(),
        facts: label.facts,
        bounds: label.bounds,
        layout,
    })
}

fn is_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Checks an asset path: `assets/` prefix, relative, no empty, `.` or `..`
/// segments, `/` separators only.
fn valid_asset_path(path: &str) -> bool {
    path.strip_prefix("assets/").is_some_and(|rest| {
        !rest.is_empty()
            && !path.contains('\\')
            && rest
                .split('/')
                .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
    })
}

impl Workspace {
    /// Returns an empty workspace. Loading system fonts takes time; create
    /// one workspace per process.
    pub fn new(options: WorkspaceOptions) -> Result<Self> {
        Ok(Self {
            docs: Vec::new(),
            next_id: 1,
            renderer: Renderer::new(RendererOptions {
                system_fonts: options.system_fonts,
            }),
            rasterizer: Rasterizer::new(),
            extra_fonts: read_font_dirs(&options.font_dirs)?,
            system_fonts: options.system_fonts,
            editor: None,
            editor_selection: Vec::new(),
        })
    }

    /// Returns the index of a document; [`EDITOR_ALIAS`] names the editor
    /// document.
    fn index(&self, id: &DocId) -> Result<usize> {
        let id = if id.as_str() == EDITOR_ALIAS {
            self.editor.as_ref().ok_or_else(no_editor)?
        } else {
            id
        };
        self.docs
            .iter()
            .position(|(d, _)| d == id)
            .ok_or_else(|| match &self.editor {
                Some(editor) => {
                    AppError::workspace(format!("Unknown document `{id}`, editor shows `{editor}`"))
                }
                None => AppError::workspace(format!("Unknown document `{id}`")),
            })
    }

    /// Returns the id of an open document, resolving [`EDITOR_ALIAS`].
    pub fn resolve(&self, id: &DocId) -> Result<DocId> {
        Ok(self.docs[self.index(id)?].0.clone())
    }

    fn insert(&mut self, doc: OpenDocument) -> DocId {
        let id = DocId(format!("doc-{}", self.next_id));
        self.next_id += 1;
        self.docs.push((id.clone(), doc));
        id
    }

    /// Returns an open document.
    pub fn document(&self, id: &DocId) -> Result<&OpenDocument> {
        Ok(&self.docs[self.index(id)?].1)
    }

    /// Returns the template of an open document.
    pub fn template(&self, id: &DocId) -> Result<&Template> {
        Ok(self.document(id)?.template())
    }

    /// Returns the reference profile of the document's template: the pin
    /// table of its tape at its resolution.
    pub fn profile(&self, id: &DocId) -> Result<DeviceProfile> {
        profile_of(self.template(id)?)
    }

    /// Creates an empty, unsaved document for laminated Brother tape of
    /// `size` mm at `resolution` (front ends pass
    /// [`crate::config::default_dpi`]).
    pub fn new_document(&mut self, size: f64, resolution: u32, name: &str) -> Result<DocId> {
        Ok(self.insert(OpenDocument::new(new_template(name, size, resolution)?)))
    }

    /// Creates an empty, unsaved document named `name` on `media`, e.g. a
    /// page.
    pub fn new_document_on(&mut self, media: Media, name: &str) -> DocId {
        self.insert(OpenDocument::new(Template::new(name, media)))
    }

    /// Opens a `.strip` ZIP, a bundle directory or a bare `.json` template.
    pub fn open(&mut self, path: &Path) -> Result<DocId> {
        let mut doc = if path.is_file() && is_ext(path, "json") {
            OpenDocument::new(load_template_json(path)?)
        } else {
            let b = Bundle::load(path)?;
            let mut doc = OpenDocument::new(b.template);
            doc.resources.assets = b.assets;
            doc.resources.fonts = b
                .fonts
                .into_iter()
                .map(|(k, v)| (k.strip_prefix("fonts/").unwrap_or(&k).to_owned(), v))
                .collect();
            doc.extra = b.extra;
            doc
        };
        doc.path = Some(path.to_path_buf());
        Ok(self.insert(doc))
    }

    /// Returns an open document of the file at `path` without unsaved
    /// changes, the first opened if several. Paths compare canonicalised,
    /// so a relative path or a symlink names the same file; a document
    /// whose file no longer exists matches nothing.
    pub fn find_unchanged(&self, path: &Path) -> Option<DocId> {
        let wanted = path.canonicalize().ok()?;
        self.docs
            .iter()
            .find(|(_, d)| {
                !d.is_dirty()
                    && d.path
                        .as_deref()
                        .is_some_and(|p| p.canonicalize().is_ok_and(|p| p == wanted))
            })
            .map(|(id, _)| id.clone())
    }

    /// Saves to `path`, else to the document's own path. The format follows
    /// the extension: `.strip` ZIP, `.json` bare template (only without
    /// assets, fonts and extra entries), otherwise a bundle directory.
    /// Bundles get a fresh `thumbnail.png` when the template renders with
    /// field defaults. Returns the path written.
    pub fn save(&mut self, id: &DocId, path: Option<&Path>) -> Result<PathBuf> {
        let idx = self.index(id)?;
        let doc = &self.docs[idx].1;
        let path = match path.or(doc.path.as_deref()) {
            Some(p) => p.to_path_buf(),
            None => return Err(AppError::workspace(format!("Missing path for `{id}`"))),
        };
        let template = &doc.document.template;
        if is_ext(&path, "json") {
            if !doc.resources.assets.is_empty()
                || !doc.resources.fonts.is_empty()
                || !doc.extra.is_empty()
            {
                return Err(AppError::workspace(format!(
                    "Cannot save `{id}` as bare JSON: assets or fonts present, expected `.strip` or directory"
                )));
            }
            let mut raw = serde_json::to_vec_pretty(template)
                .map_err(|e| AppError::Data(format!("Cannot serialize template: {e}")))?;
            raw.push(b'\n');
            write_atomic(&path, &raw)?;
        } else {
            let mut bundle = Bundle::new(template.clone());
            bundle.assets = doc.resources.assets.clone();
            bundle.fonts = doc
                .resources
                .fonts
                .iter()
                .map(|(k, v)| (format!("fonts/{k}"), v.clone()))
                .collect();
            bundle.extra = doc.extra.clone();
            bundle.thumbnail = self.thumbnail(idx);
            // A bundle directory may itself be named `*.strip`; keep its form.
            if is_ext(&path, "strip") && !path.is_dir() {
                bundle.save(&path)?;
            } else {
                bundle.save_dir(&path)?;
            }
        }
        let doc = &mut self.docs[idx].1;
        doc.document.mark_saved();
        doc.resources_dirty = false;
        doc.path = Some(path.clone());
        Ok(path)
    }

    /// Draws the preview at scale 1 with field defaults, missing required
    /// values highlighted; `None` when the template does not render that
    /// way.
    fn thumbnail(&mut self, idx: usize) -> Option<Vec<u8>> {
        let label = self.scene_with(idx, None, &Map::new()).ok()?;
        let image = label.scene.preview_image(
            &mut self.rasterizer,
            RasterScale::DESIGN,
            PreviewMode::Dots,
            Overlays::default(),
            &label.bounds,
        );
        encode_png(&image.ok()?).ok()
    }

    /// Closes a document; unsaved changes and data rows are discarded.
    /// Front ends ask the user first (see [`OpenDocument::is_dirty`]).
    /// Refuses the editor document.
    pub fn close(&mut self, id: &DocId) -> Result<OpenDocument> {
        let idx = self.index(id)?;
        let id = &self.docs[idx].0;
        if self.editor.as_ref() == Some(id) {
            return Err(AppError::workspace(format!(
                "Cannot close `{id}`: open in the editor window"
            )));
        }
        Ok(self.docs.remove(idx).1)
    }

    /// Registers the document the host editor window shows, or none, and
    /// clears the published selection. The editor document cannot be
    /// closed, so other clients of a shared workspace (MCP) cannot remove
    /// it under the editor.
    pub fn set_editor(&mut self, id: Option<DocId>) -> Result<()> {
        self.editor = match id {
            Some(id) => Some(self.resolve(&id)?),
            None => None,
        };
        self.editor_selection.clear();
        Ok(())
    }

    /// Returns the document the host editor window shows.
    pub fn editor(&self) -> Option<&DocId> {
        self.editor.as_ref()
    }

    /// Publishes the element ids selected in the editor window, in
    /// selection order.
    pub fn set_editor_selection(&mut self, selection: Vec<String>) {
        self.editor_selection = selection;
    }

    /// Returns the selection published by the editor window.
    pub fn editor_selection(&self) -> &[String] {
        &self.editor_selection
    }

    /// Makes `id` the editor document: the previous one closes, which
    /// requires it to have no unsaved changes; the host switches its window
    /// when it sees [`Workspace::editor`] change. Clears the selection.
    pub fn show_in_editor(&mut self, id: &DocId) -> Result<()> {
        let Some(current) = self.editor.clone() else {
            return Err(no_editor());
        };
        let target = self.resolve(id)?;
        if target == current {
            return Ok(());
        }
        let old = self.index(&current)?;
        if self.docs[old].1.is_dirty() {
            return Err(AppError::workspace(
                "Editor document has unsaved changes: ask the user to save or discard them",
            ));
        }
        self.docs.remove(old);
        self.editor = Some(target);
        self.editor_selection.clear();
        Ok(())
    }

    /// Returns the revision of a document; see [`DocumentInfo::revision`].
    pub fn revision(&self, id: &DocId) -> Result<u64> {
        Ok(self.document(id)?.document.revision())
    }

    /// Returns the data rows of a document.
    pub fn rows(&self, id: &DocId) -> Result<&DataRows> {
        Ok(&self.document(id)?.rows)
    }

    /// Changes the data rows of a document with `edit`. On error nothing
    /// changes. The template, its revision, the dirty flag and the undo
    /// history stay as they are.
    pub fn edit_rows<T>(
        &mut self,
        id: &DocId,
        edit: impl FnOnce(&mut DataRows) -> Result<T>,
    ) -> Result<T> {
        let idx = self.index(id)?;
        let mut rows = self.docs[idx].1.rows.clone();
        let out = edit(&mut rows)?;
        self.docs[idx].1.rows = rows;
        Ok(out)
    }

    /// Returns the data rows with the values of the template's fields only.
    /// The document keeps the values of a removed field, which undo brings
    /// back.
    pub fn field_rows(&self, id: &DocId) -> Result<Vec<Row>> {
        let doc = self.document(id)?;
        let fields = &doc.template().fields;
        Ok(doc
            .rows
            .rows()
            .iter()
            .map(|row| {
                row.iter()
                    .filter(|(k, _)| fields.iter().any(|f| f.name == **k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .collect())
    }

    /// Saves the data rows as CSV with one column per template field. Empty
    /// cells stay empty; reading the file back applies the field defaults
    /// to them.
    pub fn save_rows(&self, id: &DocId, path: &Path) -> Result<()> {
        let doc = self.document(id)?;
        let columns: Vec<String> = doc
            .template()
            .fields
            .iter()
            .map(|f| f.name.clone())
            .collect();
        write_csv(path, &columns, doc.rows.rows())
    }

    /// Lists open documents in the order they were opened.
    pub fn list(&self) -> Vec<DocumentInfo> {
        self.docs
            .iter()
            .map(|(id, d)| {
                let is_editor = self.editor.as_ref() == Some(id);
                DocumentInfo {
                    id: id.clone(),
                    name: d.document.template.name.clone(),
                    path: d.path.clone(),
                    dirty: d.is_dirty(),
                    revision: d.document.revision(),
                    can_undo: d.document.can_undo(),
                    can_redo: d.document.can_redo(),
                    undo_label: d.document.undo_label().map(str::to_owned),
                    redo_label: d.document.redo_label().map(str::to_owned),
                    media: d.document.template.media.clone(),
                    pinned: is_editor,
                    selection: is_editor.then(|| self.editor_selection.clone()),
                }
            })
            .collect()
    }

    /// Applies commands as one unlabelled undo step. On error nothing
    /// changes.
    pub fn apply(&mut self, id: &DocId, commands: Vec<Command>) -> Result<ApplyOutcome> {
        self.apply_with(id, commands, ApplyOptions::default())
    }

    /// Applies commands as one undo step carrying `options.label`. With
    /// `options.expected_revision` set, refuses a document at another
    /// revision. Layout-derived values the commands leave out are filled
    /// in from the layout of `options.row` first (see
    /// [`Workspace::complete_commands`]). On error nothing changes.
    pub fn apply_with(
        &mut self,
        id: &DocId,
        commands: Vec<Command>,
        options: ApplyOptions,
    ) -> Result<ApplyOutcome> {
        let idx = self.index(id)?;
        let actual = self.docs[idx].1.document.revision();
        if let Some(expected) = options.expected_revision
            && expected != actual
        {
            return Err(AppError::Conflict { expected, actual });
        }
        let commands = self.complete_at(idx, commands, options.row.as_ref())?;
        let doc = &mut self.docs[idx].1;
        let before: BTreeSet<String> = doc
            .document
            .template
            .walk()
            .map(|n| n.element.id().to_owned())
            .collect();
        let cmd = match commands.len() {
            0 => None,
            1 => commands.into_iter().next(),
            _ => Some(Command::Batch { commands }),
        };
        if let Some(cmd) = cmd {
            doc.change(|d| Ok(d.execute_labelled(cmd, options.label)?))?;
        }
        let template = &doc.document.template;
        // Roots of new subtrees only: a duplicated frame reports its copy,
        // not each copied child.
        let new_element_ids = template
            .walk()
            .filter(|n| {
                !before.contains(n.element.id()) && n.parent.is_none_or(|p| before.contains(p))
            })
            .map(|n| n.element.id().to_owned())
            .collect();
        Ok(ApplyOutcome {
            new_element_ids,
            issues: self.static_issues(idx),
        })
    }

    /// Returns `commands` with the layout-derived values they leave out
    /// filled in from the document's layout for `row`, laid out as its
    /// preview shows it, without applying them: placements of children that
    /// leave an auto-layout frame, positions and fill sizes of
    /// `move_to_parent`, and boxes of `auto_layout`. See
    /// [`crate::complete`]. [`Workspace::apply_with`] calls this itself.
    pub fn complete_commands(
        &mut self,
        id: &DocId,
        commands: Vec<Command>,
        row: Option<&Row>,
    ) -> Result<Vec<Command>> {
        let idx = self.index(id)?;
        self.complete_at(idx, commands, row)
    }

    fn complete_at(
        &mut self,
        idx: usize,
        commands: Vec<Command>,
        row: Option<&Row>,
    ) -> Result<Vec<Command>> {
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let row = row.cloned().unwrap_or_default();
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        let renderer = &mut self.renderer;
        let mut measure = |t: &Template| -> Result<MeasuredLabel> {
            let target = target_of(t)?;
            let mut out = renderer.measure_labels(
                t,
                std::slice::from_ref(&row),
                target.render_target(),
                &resources,
            );
            Ok(out.remove(0)?)
        };
        complete_commands(template, commands, &mut measure)
    }

    /// Returns model validation issues and missing assets.
    fn static_issues(&self, idx: usize) -> Vec<Issue> {
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let mut issues: Vec<Issue> = match target_of(template) {
            Ok(target) => target.validate(template, None),
            Err(_) => Vec::new(),
        };
        issues.extend(doc.missing_assets().iter().map(|p| Issue::missing_asset(p)));
        issues
    }

    /// Reverts the last undo step. Returns `false` when there is none.
    pub fn undo(&mut self, id: &DocId) -> Result<bool> {
        let idx = self.index(id)?;
        self.docs[idx].1.change(|d| Ok(d.undo()?))
    }

    /// Re-applies the last undone step. Returns `false` when there is none.
    pub fn redo(&mut self, id: &DocId) -> Result<bool> {
        let idx = self.index(id)?;
        self.docs[idx].1.change(|d| Ok(d.redo()?))
    }

    /// Stores an image asset; `bundle_path` starts with `assets/`. Replaces
    /// an asset of the same path. Not an undo step.
    pub fn add_asset(&mut self, id: &DocId, bundle_path: &str, bytes: Vec<u8>) -> Result<()> {
        let idx = self.index(id)?;
        if !valid_asset_path(bundle_path) {
            return Err(AppError::workspace(format!(
                "Invalid asset path `{bundle_path}`, expected `assets/<name>`"
            )));
        }
        let doc = &mut self.docs[idx].1;
        doc.resources.assets.insert(bundle_path.to_owned(), bytes);
        doc.resources_dirty = true;
        Ok(())
    }

    /// Lists font families: installed fonts (if enabled), the workspace font
    /// directories and, with `doc`, that document's embedded fonts.
    /// `search` keeps families containing it, ignoring case.
    pub fn fonts(
        &mut self,
        search: Option<&str>,
        doc: Option<&DocId>,
    ) -> Result<Vec<FontFamilyInfo>> {
        let empty = MemoryResources::default();
        let doc_res = match doc {
            Some(id) => &self.docs[self.index(id)?].1.resources,
            None => &empty,
        };
        self.renderer.load_fonts(&Layered {
            doc: doc_res,
            extra: &self.extra_fonts,
        });
        let needle = search.map(str::to_lowercase);
        Ok(self
            .renderer
            .font_families()
            .into_iter()
            .filter(|f| {
                needle
                    .as_deref()
                    .is_none_or(|n| f.family.to_lowercase().contains(n))
            })
            .collect())
    }

    /// Copies the font files of the faces the document's text uses into the
    /// document. Faces whose licence restricts embedding are skipped; files
    /// already embedded stay. Not an undo step.
    pub fn embed_fonts(&mut self, id: &DocId) -> Result<EmbedOutcome> {
        let idx = self.index(id)?;
        let mut refs: Vec<FontRef> = Vec::new();
        for n in self.docs[idx].1.document.template.walk() {
            if let ElementKind::Text(t) = n.element.kind()
                && !refs.contains(&t.font)
            {
                refs.push(t.font.clone());
            }
        }
        self.renderer.load_fonts(&Layered {
            doc: &self.docs[idx].1.resources,
            extra: &self.extra_fonts,
        });
        let mut out = EmbedOutcome::default();
        let mut files = Vec::new();
        for font in &refs {
            match self.renderer.font_file_for(font) {
                None => out.unresolved.push(font.family.clone()),
                Some(f) if !f.embedding.allows_embedding() => {
                    out.skipped_restricted.push(font.family.clone());
                }
                Some(f) => files.push(f),
            }
        }
        let doc = &mut self.docs[idx].1;
        for f in files {
            let present = doc
                .resources
                .fonts
                .iter()
                .any(|(name, data)| *name == f.file_name || *data == f.data);
            if !present && !out.embedded.contains(&f.file_name) {
                out.embedded.push(f.file_name.clone());
                doc.resources.fonts.insert(f.file_name, f.data);
            }
        }
        out.unresolved.dedup();
        out.skipped_restricted.dedup();
        if !out.embedded.is_empty() {
            doc.resources_dirty = true;
        }
        Ok(out)
    }

    fn render_at(&mut self, idx: usize, data: &Map<String, Value>) -> Result<RenderedLabel> {
        self.render_with(idx, None, data)
    }

    /// Renders `template` (the document's own when `None`) with the
    /// document's assets and fonts.
    fn render_with(
        &mut self,
        idx: usize,
        template: Option<&Template>,
        data: &Map<String, Value>,
    ) -> Result<RenderedLabel> {
        let doc = &self.docs[idx].1;
        let template = template.unwrap_or(&doc.document.template);
        let target = target_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        Ok(self
            .renderer
            .render(template, data, target.render_target(), &resources)?)
    }

    /// Builds the scene of `template` (the document's own when `None`)
    /// with the document's assets and fonts.
    fn scene_with(
        &mut self,
        idx: usize,
        template: Option<&Template>,
        data: &Map<String, Value>,
    ) -> Result<LabelScene> {
        let doc = &self.docs[idx].1;
        let template = template.unwrap_or(&doc.document.template);
        let target = target_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        Ok(self
            .renderer
            .scene(template, data, target.render_target(), &resources)?)
    }

    /// Builds the scene of `template` with `data` bound like
    /// [`Workspace::render_template`], without rasterizing. The scene
    /// holds its fonts and images, so it rasterizes without the workspace.
    pub fn template_scene(
        &mut self,
        id: &DocId,
        template: &Template,
        data: &Map<String, Value>,
    ) -> Result<LabelScene> {
        let idx = self.index(id)?;
        self.scene_with(idx, Some(template), data)
    }

    /// Renders `template` as printed with `data` bound, using the assets
    /// and embedded fonts of document `id`. The document stays unchanged.
    /// Fails for a missing required value an element shows;
    /// [`Workspace::template_scene`] builds that label for previews.
    pub fn render_template(
        &mut self,
        id: &DocId,
        template: &Template,
        data: &Map<String, Value>,
    ) -> Result<RenderedLabel> {
        let idx = self.index(id)?;
        self.render_with(idx, Some(template), data)
    }

    /// Renders `template` like [`Workspace::render_template`] and returns
    /// it as PNG like [`Workspace::render_preview`].
    pub fn preview_template(
        &mut self,
        id: &DocId,
        template: &Template,
        data: &Map<String, Value>,
        request: PreviewRequest,
    ) -> Result<PreviewOutcome> {
        let idx = self.index(id)?;
        let label = self.scene_with(idx, Some(template), data)?;
        preview_outcome(
            label,
            &template.media,
            layout_of(template)?,
            request,
            &mut self.rasterizer,
        )
    }

    /// Draws `text` on one line in the face `font` resolves to, for font
    /// selectors; with `doc`, that document's embedded fonts take part.
    /// `None` for unknown families, empty text and sizes outside 1 to
    /// 512 px. See [`Renderer::font_sample`].
    pub fn font_sample(
        &mut self,
        doc: Option<&DocId>,
        font: &FontRef,
        text: &str,
        size_px: f32,
    ) -> Result<Option<FontSample>> {
        let empty = MemoryResources::default();
        let doc_res = match doc {
            Some(id) => &self.docs[self.index(id)?].1.resources,
            None => &empty,
        };
        self.renderer.load_fonts(&Layered {
            doc: doc_res,
            extra: &self.extra_fonts,
        });
        Ok(self.renderer.font_sample(font, text, size_px))
    }

    /// Renders the label with `data` bound and returns it as PNG.
    pub fn render_preview(
        &mut self,
        id: &DocId,
        data: &Map<String, Value>,
        request: PreviewRequest,
    ) -> Result<PreviewOutcome> {
        let idx = self.index(id)?;
        let label = self.scene_with(idx, None, data)?;
        let template = &self.docs[idx].1.document.template;
        preview_outcome(
            label,
            &template.media,
            layout_of(template)?,
            request,
            &mut self.rasterizer,
        )
    }

    /// Draws a whole sheet of a document on label sheet media as PNG, with
    /// one label per row (no rows: one label with field defaults) where
    /// `allocator` puts them. `sheet` counts the sheets that hold labels
    /// from 0. Renders only the rows on that sheet. Fails for other media.
    pub fn render_sheet_preview(
        &mut self,
        id: &DocId,
        rows: &[Row],
        sheet: usize,
        allocator: &dyn SheetAllocator,
        request: PreviewRequest,
    ) -> Result<SheetPreviewOutcome> {
        let idx = self.index(id)?;
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let rows = numbered(rows);
        let sheets = PreviewSheets::new(&template.media, rows.len(), allocator)?;
        let count = sheets.sheets().len();
        let composed = sheets.sheets().get(sheet).ok_or_else(|| {
            AppError::workspace(format!(
                "Invalid sheet number {}, expected 1 to {count}",
                sheet as u128 + 1
            ))
        })?;
        let target = target_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        let renderer = &mut self.renderer;
        let mut issues = Vec::new();
        let drawn = sheets.draw(
            composed,
            |label| {
                let (n, row) = &rows[label];
                let label = renderer.scene(template, row, target.render_target(), &resources)?;
                let tag = row_tag(*n, rows.len());
                issues.extend(label.issues.into_iter().map(|i| Issue::from_render(i, tag)));
                Ok(label.scene)
            },
            request,
            &mut self.rasterizer,
        )?;
        let paper = sheets.paper();
        Ok(SheetPreviewOutcome {
            png: encode_png(&drawn.image)?,
            width: drawn.image.width(),
            height: drawn.image.height(),
            mode: drawn.mode,
            length_mm: paper.outer(paper.orientation().feed_axis()),
            sheets: count,
            labels: rows.len(),
            rows: composed.labels.iter().map(|l| rows[l.label].0).collect(),
            issues,
            layout: layout_of(template)?,
        })
    }

    /// Takes the paper size and margins of page printer `printer` with the
    /// capabilities `caps` into the document's media
    /// ([`paper_from_printer`]), as one undo step. A document that has them
    /// already stays unchanged. Contacts no printer: read `caps` with
    /// [`crate::PageTarget::capabilities`] while the workspace is unlocked.
    pub fn use_printer_paper(
        &mut self,
        id: &DocId,
        printer: &str,
        caps: &PageCapabilities,
        options: ApplyOptions,
    ) -> Result<PrinterPaperOutcome> {
        let previous_media = self.template(id)?.media.clone();
        let taken = paper_from_printer(printer, &previous_media, caps)?;
        let commands = if taken.media == previous_media {
            Vec::new()
        } else {
            vec![Command::SetMedia {
                media: taken.media.clone(),
            }]
        };
        let issues = self.apply_with(id, commands, options)?.issues;
        Ok(PrinterPaperOutcome {
            taken,
            previous_media,
            issues,
        })
    }

    /// Returns the printable area of the document's tape.
    pub fn layout(&self, id: &DocId) -> Result<LayoutFacts> {
        layout_of(self.template(id)?)
    }

    /// Renders one label per row as printed (no rows: one label with field
    /// defaults). Render issues stay on each [`RenderedLabel`]. Fails for
    /// a missing required value an element shows.
    pub fn render_labels(&mut self, id: &DocId, rows: &[Row]) -> Result<Vec<RenderedLabel>> {
        let idx = self.index(id)?;
        numbered(rows)
            .iter()
            .map(|(_, row)| self.render_at(idx, row))
            .collect()
    }

    /// Builds the scene of one label per row like
    /// [`Workspace::render_labels`] (no rows: one label with field
    /// defaults), without rasterizing. Render issues, missing required
    /// values among them, stay on each [`LabelScene`].
    pub fn label_scenes(&mut self, id: &DocId, rows: &[Row]) -> Result<Vec<LabelScene>> {
        let idx = self.index(id)?;
        numbered(rows)
            .iter()
            .map(|(_, row)| self.scene_with(idx, None, row))
            .collect()
    }

    /// Returns the label length and resolved element bounds of each row
    /// (no rows: one row of field defaults) as [`Workspace::label_scenes`]
    /// lays them out, without drawing. A row that cannot render fails
    /// alone. See [`Renderer::measure_labels`] for the bounds coordinates.
    pub fn measure_labels(
        &mut self,
        id: &DocId,
        rows: &[Row],
    ) -> Result<Vec<Result<MeasuredLabel>>> {
        let idx = self.index(id)?;
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let target = target_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        let rows: Vec<Row> = numbered(rows).into_iter().map(|(_, r)| r).collect();
        Ok(self
            .renderer
            .measure_labels(template, &rows, target.render_target(), &resources)
            .into_iter()
            .map(|m| m.map_err(AppError::from))
            .collect())
    }

    /// Checks the document as the CLI's `validate` does: model validation
    /// against the loaded tape, missing assets, then a render of each row
    /// (no rows: one row of field defaults). Also returns the resolved
    /// element sizes per row.
    pub fn validate(
        &mut self,
        id: &DocId,
        rows: &[Row],
        loaded_tape: Option<&Cassette>,
    ) -> Result<ValidateOutcome> {
        let idx = self.index(id)?;
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let target = target_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        Ok(check_template_rows(
            &mut self.renderer,
            template,
            &target,
            &resources,
            &doc.missing_assets(),
            &numbered(rows),
            loaded_tape,
        ))
    }

    /// Copies what printing the document needs: template, assets, the
    /// workspace and document fonts, and `rows` as (1-based row number,
    /// row); no rows prints one label with field defaults. The snapshot
    /// prints without the workspace, so a shared workspace stays unlocked
    /// while the printer is contacted.
    pub fn print_snapshot(&self, id: &DocId, rows: Vec<(usize, Row)>) -> Result<PrintSnapshot> {
        let doc = self.document(id)?;
        let mut resources = MemoryResources {
            assets: doc.resources.assets.clone(),
            fonts: self.extra_fonts.clone(),
        };
        resources.fonts.extend(
            doc.resources
                .fonts
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        Ok(PrintSnapshot {
            template: doc.document.template.clone(),
            resources,
            missing_assets: doc.missing_assets(),
            rows: if rows.is_empty() {
                vec![(1, Row::new())]
            } else {
                rows
            },
            system_fonts: self.system_fonts,
        })
    }

    /// Prints the open document, saved or not, on `printer` (name or URI;
    /// the configured default when `None`). One label per row; no rows
    /// prints one label with field defaults. See [`printing::print`].
    pub fn print(
        &mut self,
        id: &DocId,
        printer: Option<&str>,
        rows: &[Row],
        opts: &PrintOptions,
    ) -> std::result::Result<PrintOutcome, Failure> {
        let idx = self.index(id)?;
        let doc = &self.docs[idx].1;
        let extra = &self.extra_fonts;
        printing::print(printer, opts, &mut self.renderer, || {
            Ok(PrintInput {
                template: Cow::Borrowed(&doc.document.template),
                resources: Box::new(Layered {
                    doc: &doc.resources,
                    extra,
                }),
                missing_assets: doc.missing_assets(),
                rows: numbered(rows),
            })
        })
    }
}

fn no_editor() -> AppError {
    AppError::workspace("No editor window")
}

/// Owned print input of a document; see [`Workspace::print_snapshot`].
#[derive(Debug, Clone)]
pub struct PrintSnapshot {
    pub template: Template,
    /// Assets of the document; fonts of the workspace directories and the
    /// document, the document's taking precedence on equal names.
    pub resources: MemoryResources,
    pub missing_assets: Vec<String>,
    /// Rows as (1-based row number, row); never empty.
    pub rows: Vec<(usize, Row)>,
    /// Installed fonts take part, as in the workspace's renderer.
    pub system_fonts: bool,
}

impl PrintSnapshot {
    /// Prints the snapshot like [`Workspace::print`], with a renderer of
    /// its own (loading installed fonts takes a moment).
    pub fn print(
        self,
        printer: Option<&str>,
        opts: &PrintOptions,
    ) -> std::result::Result<PrintOutcome, Failure> {
        let mut renderer = Renderer::new(RendererOptions {
            system_fonts: self.system_fonts,
        });
        printing::print(printer, opts, &mut renderer, move || {
            Ok(PrintInput {
                template: Cow::Owned(self.template),
                resources: Box::new(self.resources),
                missing_assets: self.missing_assets,
                rows: self.rows,
            })
        })
    }

    /// Prints the reference sheet of the snapshot's label sheet
    /// ([`reference_sheet::print_reference_sheet`]); the rows take no part.
    pub fn print_reference_sheet(
        &self,
        printer: Option<&str>,
        allow_media_mismatch: bool,
    ) -> std::result::Result<ReferenceSheetOutcome, Failure> {
        let mut renderer = Renderer::new(RendererOptions {
            system_fonts: self.system_fonts,
        });
        reference_sheet::print_reference_sheet(
            printer,
            &self.template,
            allow_media_mismatch,
            &mut renderer,
            &self.resources,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_paths() {
        assert!(valid_asset_path("assets/logo.png"));
        assert!(valid_asset_path("assets/icons/a.svg"));
        assert!(!valid_asset_path("assets/"));
        assert!(!valid_asset_path("logo.png"));
        assert!(!valid_asset_path("assets/../x.png"));
        assert!(!valid_asset_path("assets//x.png"));
        assert!(!valid_asset_path("assets\\x.png"));
    }

    #[test]
    fn workspace_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Workspace>();
    }
}
