//! Open documents for interactive front ends (MCP server, GUI).
//!
//! A [`Workspace`] holds documents by [`DocId`], one shared [`Renderer`]
//! and the extra font files of the front end. Every operation addresses a
//! document by id, so the MCP server and the GUI drive the same API.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use stripsmith_bundle::{Bundle, load_template_json};
use stripsmith_model::{
    Command, DeviceProfile, Document, ElementKind, FontRef, TapeSpec, Template, device_profile,
    validate,
};
use stripsmith_render::{
    FontFamilyInfo, FontSample, MemoryResources, PreviewOptions, RenderedLabel, Renderer,
    RendererOptions, Resources, encode_png,
};

use crate::check::check_template;
use crate::data::Row;
use crate::error::{AppError, Result};
use crate::issue::Issue;
use crate::load::{missing_assets, new_template, read_font_dirs};
use crate::printing::{self, PrintInput, PrintOptions, PrintOutcome};
use crate::state::write_atomic;

/// Largest preview scale; bounds the PNG size a client can request.
pub const MAX_PREVIEW_SCALE: f32 = 32.0;

/// Identifier of an open document, e.g. `doc-1`. Ids are not reused within
/// a workspace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

/// Template under edit with its bundle content.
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
    /// Assets or fonts changed since the last save. These changes are not
    /// part of the undo history.
    resources_dirty: bool,
    /// Open in a host editor; [`Workspace::close`] refuses it.
    pinned: bool,
}

impl OpenDocument {
    fn new(template: Template) -> Self {
        Self {
            document: Document::new(template),
            resources: MemoryResources::default(),
            path: None,
            extra: BTreeMap::new(),
            resources_dirty: false,
            pinned: false,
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

    /// Returns asset paths the template references but the document lacks.
    pub fn missing_assets(&self) -> Vec<String> {
        missing_assets(&self.document.template, &self.resources.assets)
    }
}

/// Summary of an open document for listings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentInfo {
    pub id: DocId,
    pub name: String,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    /// Increases on every change, undo and redo; views key caches on it.
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub tape_width_mm: f64,
    /// Open in a host editor (the GUI); the user sees changes live, and
    /// the document cannot be closed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

/// Result of [`Workspace::apply`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApplyOutcome {
    /// Ids of elements that did not exist before, in z-order.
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

/// Preview settings of [`Workspace::render_preview`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewRequest {
    /// Preview pixels per printer dot, above 0 and at most
    /// [`MAX_PREVIEW_SCALE`].
    pub scale: f32,
    /// Outlines the printable area and marks the margins.
    pub overlays: bool,
}

impl Default for PreviewRequest {
    fn default() -> Self {
        Self {
            scale: 4.0,
            overlays: false,
        }
    }
}

/// Result of [`Workspace::render_preview`].
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewOutcome {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub length_mm: f64,
    pub issues: Vec<Issue>,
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
    /// Fonts of `font_dirs`, keyed by file name.
    extra_fonts: BTreeMap<String, Vec<u8>>,
    /// The renderer loads installed fonts.
    system_fonts: bool,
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

/// Returns the profile of the template's device.
fn profile_of(template: &Template) -> Result<DeviceProfile> {
    device_profile(&template.device)
        .ok_or_else(|| AppError::workspace(format!("Unknown device `{}`", template.device)))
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

fn check_scale(scale: f32) -> Result<()> {
    if scale > 0.0 && scale <= MAX_PREVIEW_SCALE {
        Ok(())
    } else {
        Err(AppError::workspace(format!(
            "Invalid scale {scale}, expected above 0 and at most {MAX_PREVIEW_SCALE}"
        )))
    }
}

fn preview_outcome(label: RenderedLabel, request: PreviewRequest) -> Result<PreviewOutcome> {
    let image = label.preview(&PreviewOptions {
        scale: request.scale,
        show_printable_area: request.overlays,
        show_margins: request.overlays,
    });
    Ok(PreviewOutcome {
        png: encode_png(&image)?,
        width: image.width(),
        height: image.height(),
        length_mm: label.length_mm,
        issues: label
            .issues
            .into_iter()
            .map(|i| Issue::from_render(i, None))
            .collect(),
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
            extra_fonts: read_font_dirs(&options.font_dirs)?,
            system_fonts: options.system_fonts,
        })
    }

    fn index(&self, id: &DocId) -> Result<usize> {
        self.docs
            .iter()
            .position(|(d, _)| d == id)
            .ok_or_else(|| AppError::workspace(format!("Unknown document `{id}`")))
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

    /// Returns the device profile of the document's template.
    pub fn profile(&self, id: &DocId) -> Result<DeviceProfile> {
        profile_of(self.template(id)?)
    }

    /// Creates an empty, unsaved document for laminated tape.
    pub fn new_document(&mut self, tape_width_mm: f64, name: &str) -> DocId {
        self.insert(OpenDocument::new(new_template(name, tape_width_mm)))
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

    /// Renders the preview at scale 1 with field defaults; `None` when the
    /// template does not render that way.
    fn thumbnail(&mut self, idx: usize) -> Option<Vec<u8>> {
        let label = self.render_at(idx, &Map::new()).ok()?;
        encode_png(&label.preview(&PreviewOptions {
            scale: 1.0,
            ..PreviewOptions::default()
        }))
        .ok()
    }

    /// Closes a document; unsaved changes are discarded. Front ends ask the
    /// user first (see [`OpenDocument::is_dirty`]). Refuses a pinned
    /// document.
    pub fn close(&mut self, id: &DocId) -> Result<OpenDocument> {
        let idx = self.index(id)?;
        if self.docs[idx].1.pinned {
            return Err(AppError::workspace(format!(
                "Cannot close `{id}`: open in the editor window"
            )));
        }
        Ok(self.docs.remove(idx).1)
    }

    /// Marks a document as open in a host editor, or releases it. A pinned
    /// document cannot be closed, so other clients of a shared workspace
    /// (MCP) cannot remove it under the editor.
    pub fn set_pinned(&mut self, id: &DocId, pinned: bool) -> Result<()> {
        let idx = self.index(id)?;
        self.docs[idx].1.pinned = pinned;
        Ok(())
    }

    /// Returns the revision of a document; see [`DocumentInfo::revision`].
    pub fn revision(&self, id: &DocId) -> Result<u64> {
        Ok(self.document(id)?.document.revision())
    }

    /// Lists open documents in the order they were opened.
    pub fn list(&self) -> Vec<DocumentInfo> {
        self.docs
            .iter()
            .map(|(id, d)| DocumentInfo {
                id: id.clone(),
                name: d.document.template.name.clone(),
                path: d.path.clone(),
                dirty: d.is_dirty(),
                revision: d.document.revision(),
                can_undo: d.document.can_undo(),
                can_redo: d.document.can_redo(),
                tape_width_mm: d.document.template.tape.width_mm,
                pinned: d.pinned,
            })
            .collect()
    }

    /// Applies commands as one undo step. On error nothing changes.
    pub fn apply(&mut self, id: &DocId, commands: Vec<Command>) -> Result<ApplyOutcome> {
        let idx = self.index(id)?;
        let doc = &mut self.docs[idx].1;
        let before: Vec<String> = doc
            .document
            .template
            .elements
            .iter()
            .map(|e| e.id.clone())
            .collect();
        let cmd = match commands.len() {
            0 => None,
            1 => commands.into_iter().next(),
            _ => Some(Command::Batch { commands }),
        };
        if let Some(cmd) = cmd {
            doc.document.execute(cmd)?;
        }
        let template = &doc.document.template;
        let new_element_ids = template
            .elements
            .iter()
            .filter(|e| !before.contains(&e.id))
            .map(|e| e.id.clone())
            .collect();
        Ok(ApplyOutcome {
            new_element_ids,
            issues: self.static_issues(idx),
        })
    }

    /// Returns model validation issues and missing assets.
    fn static_issues(&self, idx: usize) -> Vec<Issue> {
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let mut issues: Vec<Issue> = match profile_of(template) {
            Ok(profile) => validate(template, &profile, None)
                .into_iter()
                .map(Issue::from_validation)
                .collect(),
            Err(_) => Vec::new(),
        };
        issues.extend(doc.missing_assets().iter().map(|p| Issue::missing_asset(p)));
        issues
    }

    /// Reverts the last undo step. Returns `false` when there is none.
    pub fn undo(&mut self, id: &DocId) -> Result<bool> {
        let idx = self.index(id)?;
        Ok(self.docs[idx].1.document.undo()?)
    }

    /// Re-applies the last undone step. Returns `false` when there is none.
    pub fn redo(&mut self, id: &DocId) -> Result<bool> {
        let idx = self.index(id)?;
        Ok(self.docs[idx].1.document.redo()?)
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
        for e in &self.docs[idx].1.document.template.elements {
            if let ElementKind::Text(t) = &e.kind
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
        let profile = profile_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        Ok(self.renderer.render(template, data, &profile, &resources)?)
    }

    /// Renders `template` with `data` bound, using the assets and embedded
    /// fonts of document `id`. The document stays unchanged; front ends
    /// render edits in progress (a drag) this way before applying them.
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
        check_scale(request.scale)?;
        let label = self.render_with(idx, Some(template), data)?;
        preview_outcome(label, request)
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
        check_scale(request.scale)?;
        let label = self.render_at(idx, data)?;
        preview_outcome(label, request)
    }

    /// Renders one label per row (no rows: one label with field defaults).
    /// Render issues stay on each [`RenderedLabel`].
    pub fn render_labels(&mut self, id: &DocId, rows: &[Row]) -> Result<Vec<RenderedLabel>> {
        let idx = self.index(id)?;
        numbered(rows)
            .iter()
            .map(|(_, row)| self.render_at(idx, row))
            .collect()
    }

    /// Checks the document as the CLI's `validate` does: model validation
    /// against the loaded tape, missing assets, then a render of each row
    /// (no rows: one row of field defaults).
    pub fn validate(
        &mut self,
        id: &DocId,
        rows: &[Row],
        loaded_tape: Option<&TapeSpec>,
    ) -> Result<Vec<Issue>> {
        let idx = self.index(id)?;
        let doc = &self.docs[idx].1;
        let template = &doc.document.template;
        let profile = profile_of(template)?;
        let resources = Layered {
            doc: &doc.resources,
            extra: &self.extra_fonts,
        };
        Ok(check_template(
            &mut self.renderer,
            template,
            &profile,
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
    ) -> Result<PrintOutcome> {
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
    pub fn print(self, printer: Option<&str>, opts: &PrintOptions) -> Result<PrintOutcome> {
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
