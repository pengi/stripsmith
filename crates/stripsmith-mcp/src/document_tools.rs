//! Document, editing, asset, font and output tools.

use std::num::NonZeroU32;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rmcp::handler::server::tool::schema_for_output;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{schemars, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use stripsmith_app::{
    AppError, ApplyOptions, DocId, DocumentInfo, ElementBounds, ElementFacts, Issue, LayoutFacts,
    ModeRequest, PreviewMode, PreviewRequest, PreviewScale, Row, SHEET_ALLOCATOR, ValidateOutcome,
    Workspace, default_dpi, delete_preset, get_preset, import_rows, list_presets, read_rows,
    save_preset,
};
use stripsmith_model::{
    Axis, Cassette, Command, DEFAULT_PAGE_MARGIN_MM, DEFAULT_PAGE_RESOLUTION, LabelGap,
    LabelSheetMedia, Media, Padding, PageMedia, PageOutput, PageSize, PaperSpec, SheetGridLayout,
    TapeProduct, Template, WhenMissing, command_schema, common_page_sizes, format_mm,
    page_display_name, resolutions, template_schema,
};

use crate::StripsmithServer;
use crate::util::{Res, ToolError, confine, json_content, reply, reply_blocks, reply_structured};

/// Undo label of an edit without its own label.
const AI_EDIT_LABEL: &str = "AI edit";
/// Prefix of the undo labels of agent edits.
const AI_PREFIX: &str = "AI: ";

/// Returns the undo label of an agent edit: `AI: <label>`, or the label
/// as given when it already carries the prefix (any case), so a client
/// that adds it itself does not get `AI: AI: ...`.
pub(crate) fn ai_label(label: Option<&str>) -> String {
    match label.map(str::trim) {
        Some("") | None => AI_EDIT_LABEL.to_owned(),
        Some(l) if l.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("ai:")) => l.to_owned(),
        Some(l) => format!("{AI_PREFIX}{l}"),
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct OpenParams {
    /// Path of a `.strip` file, a bundle directory or a bare `.json` template.
    path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct NewParams {
    /// Tape size across the feed in mm: 3.5, 6, 9, 12, 18, 24 or 36 (36 at
    /// resolution 360 only). Give exactly one of `size` (tape), `page_size`
    /// (page) and `label_sheet`.
    size: Option<f64>,
    /// Page size for a template on a page printer's paper: a common name
    /// from list_page_sizes (`A4`, `Letter`), a PWG media name
    /// (`iso_a4_210x297mm`, `custom_100x150mm_100x150mm`) or `<W>x<H>mm`.
    /// Pages start in portrait; see `landscape`.
    page_size: Option<String>,
    /// Sheet of equal labels on a page printer's paper; the template designs
    /// one label. Either a grid, or a saved `preset` (see
    /// list_label_sheet_presets).
    label_sheet: Option<NewLabelSheet>,
    /// Turns a `page_size` page to landscape (width above height). Default
    /// false. Pages only: a label sheet has its own `landscape`.
    landscape: Option<bool>,
    /// Resolution the label is designed for, dots per inch. Tape: 180
    /// (PT-P750W, PT-H500 and PT-E families) or 360 (PT-P900 family),
    /// default the default printer's resolution, else 180. Page and label
    /// sheet: 72 to 1200, default 300.
    resolution: Option<u32>,
    /// How a page or label sheet goes to the printer: `vector` (default; a
    /// PDF of outlines, sharp at any printer resolution) or `raster` (a
    /// bitmap at `resolution`). Not for tape.
    output: Option<PageOutput>,
    /// Template name; defaults to `untitled`.
    name: Option<String>,
}

/// Sheet of `new_template` `label_sheet`: a grid, or a saved preset.
#[derive(schemars::JsonSchema)]
#[schemars(untagged)]
pub enum NewLabelSheet {
    Grid(LabelSheetParams),
    Preset(PresetParams),
}

/// Picks the form by the key `preset`: an untagged derive reports every
/// mistake as "did not match any variant", without the key at fault.
impl<'de> Deserialize<'de> for NewLabelSheet {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        if value.get("preset").is_some() {
            PresetParams::deserialize(value).map(Self::Preset)
        } else {
            LabelSheetParams::deserialize(value).map(Self::Grid)
        }
        .map_err(serde::de::Error::custom)
    }
}

/// Saved layout for `label_sheet`; `resolution` and `output` of the
/// template apply, the preset gives paper size, orientation, grid, gap and
/// margins.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetParams {
    /// Name of a preset from list_label_sheet_presets.
    preset: String,
}

/// Sheet of `label_sheet`. Columns, rows, gaps and margins count in the
/// design view, after `landscape`.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LabelSheetParams {
    /// Size of the whole sheet, as the `page_size` of a page: a common name
    /// (`A4`, `Letter`), a PWG media name or `<W>x<H>mm`.
    page_size: String,
    /// Turns the sheet to landscape (width above height). Default false.
    #[serde(default)]
    landscape: bool,
    /// Labels across the width, at least 1. Default 3, in landscape 8.
    #[schemars(range(min = 1))]
    columns: Option<u32>,
    /// Labels down the height, at least 1. Default 8, in landscape 3.
    #[schemars(range(min = 1))]
    rows: Option<u32>,
    /// Blank space in mm between neighbouring labels: `x` between columns,
    /// `y` between rows. Default 0.
    #[serde(default)]
    gap: LabelGap,
    /// Space in mm at the edges of the sheet outside the label area; a side
    /// left out is 0. Default 0.
    #[serde(default)]
    sheet_margins: Padding,
    /// Unused space in mm inside every label; a side left out is 0. Default
    /// 5 on every side.
    label_margins: Option<Padding>,
}

/// Whole sheet of `render_preview`.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetParams {
    /// Data rows, one label each, `[{field: value}]`, e.g. those of
    /// get_data_rows. They fill the sheets as print_labels prints them.
    /// Without rows, one label with field defaults.
    #[serde(default)]
    rows: Vec<Row>,
    /// 1-based number of the sheet to show. Default 1.
    #[serde(default = "first_sheet")]
    #[schemars(range(min = 1))]
    number: usize,
}

fn first_sheet() -> usize {
    1
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SaveParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Target path. `.strip` writes a ZIP bundle, `.json` a bare template
    /// (only without assets or fonts), anything else a bundle directory.
    /// Defaults to the path the document was opened from or saved to.
    path: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct DocParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ShowParams {
    /// Document id from list_documents.
    doc: String,
    /// Closes the window's document although its data rows hold values.
    /// Default false: the call is refused then.
    #[serde(default)]
    discard_data_rows: bool,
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
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Commands applied in order as one undo step. All or nothing: if one
    /// fails, the template stays unchanged.
    commands: Vec<Command>,
    /// Short description of the change, e.g. `add name text`. The server
    /// adds the `AI: ` prefix (the user's undo history shows `AI: add name
    /// text`); do not add it yourself.
    label: Option<String>,
    /// Refuses the change unless the document is at this revision (from
    /// list_documents, get_template or the last apply_commands), so edits
    /// the user made meanwhile are not overwritten.
    expected_revision: Option<u64>,
    /// Data row, `{field: value}`, whose layout supplies the values the
    /// commands leave out: `placements` of set_layout, ungroup and
    /// group_elements, `position` and `size` of move_to_parent, `bounds` of
    /// auto_layout. Fields without a value use their default; a missing
    /// required value counts as its placeholder text, `{{ name }}`.
    row: Option<Row>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct AddAssetParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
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
    /// Keeps products whose code or description contains every
    /// whitespace-separated word of this text, in any order, ignoring case
    /// (e.g. `tze-2`, `heat-shrink`, `12 yellow`).
    search: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct PreviewParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Values for the template's fields, `{field: value}`, e.g. a row of
    /// get_data_rows. Fields without a value use their default. Not with
    /// `sheet`.
    data: Option<Map<String, Value>>,
    /// Shows a whole sheet of a document on `label_sheet` media, with the
    /// labels of `rows` in place, instead of one label.
    sheet: Option<SheetParams>,
    /// Preview pixels per printer dot, above 0 and at most 32. Default 4
    /// for tape; for a page, a whole label sheet or one label of it the
    /// scale that renders its long side at 2000 pixels (A4 at 300 dpi:
    /// 0.57), at most 1. Tape at the default scale
    /// shows printer dots. Not with `pixels_per_mm`.
    scale: Option<f32>,
    /// Preview pixels per mm, an alternative to `scale`: above 0 and at
    /// most the pixels per mm of scale 32 on the media's grid (A4 at
    /// 4 pixels per mm is about 840 × 1188). Not with `scale`.
    pixels_per_mm: Option<f32>,
    /// What the image shows. `dots`: printer dots as printed, one block
    /// per dot (images dithered); a page is rasterized at its full print
    /// resolution first. `smooth`: antialiased coverage at the preview
    /// scale, images in grey levels; rasterized at the preview scale
    /// directly, so large pages are fast. `auto` (default): `dots` for
    /// tape, labels and raster pages at 1 or more preview pixels per
    /// dot; `smooth` below that and for vector pages at every scale. The
    /// result's `mode` names the look drawn.
    mode: Option<ModeRequest>,
    /// Outline the printable area and mark the margins; with `sheet`,
    /// outline every label of the sheet instead. Default false.
    overlays: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ValidateParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Data rows, one label each, `[{field: value}]`, e.g. those of
    /// get_data_rows. Without rows, one row of field defaults is checked.
    data: Option<Vec<Row>>,
    /// Loaded tape cassette to check the template against: `size` in mm
    /// and `material` (`type`, `color`, `text_color`).
    tape: Option<Cassette>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MeasureParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Data rows, one label each, `[{field: value}]`, e.g. those of
    /// get_data_rows. Without rows, one row of field defaults.
    rows: Option<Vec<Row>>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SetRowsParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Rows to set, `[{field: value}]`, one label each; keys are the names
    /// of the template's fields. Give either `rows` or `path`, not both.
    rows: Option<Vec<Row>>,
    /// Local `.csv` (header row: field names) or `.json` file (array of
    /// objects) to read the rows from. Give either `rows` or `path`, not
    /// both.
    path: Option<String>,
    /// `replace` (default) replaces all rows; `append` adds the rows at the
    /// end (rows without any value are placeholders and go).
    mode: Option<RowsMode>,
    /// 1-based number, in the resulting rows, of the row the editor shows
    /// on the label. Default: the first row after `replace`, unchanged
    /// after `append`.
    shown_row: Option<usize>,
    /// Refuses the change unless the rows are at this revision (from
    /// get_data_rows or the last change). Required to replace rows that
    /// hold any value: rows have no undo.
    expected_revision: Option<u64>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RowsMode {
    #[default]
    Replace,
    Append,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ShowRowParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// 1-based number of the row to show.
    row: usize,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SaveRowsParams {
    /// Document id from list_documents, or `editor` for the document in
    /// the editor window.
    doc: String,
    /// Target `.csv` file; an existing file is overwritten.
    path: String,
}

/// State of a document's data rows.
#[derive(Serialize, schemars::JsonSchema)]
pub struct RowsState {
    doc: DocId,
    /// Revision of the rows, separate from the template's; pass as
    /// `expected_revision` to set_data_rows. Increases on every change,
    /// also when another row is shown.
    revision: u64,
    /// Number of rows, at least 1.
    row_count: usize,
    /// 1-based number of the row the editor shows on the label.
    shown_row: usize,
}

impl RowsState {
    fn of(ws: &Workspace, doc: DocId) -> Res<Self> {
        let rows = ws.rows(&doc)?;
        Ok(Self {
            revision: rows.revision(),
            row_count: rows.count(),
            shown_row: rows.shown() + 1,
            doc,
        })
    }
}

/// Output of `get_data_rows`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct RowsRead {
    #[serde(flatten)]
    state: RowsState,
    /// Names of the template's fields: the columns rows can hold.
    fields: Vec<String>,
    /// Values per row, `{field: value}`; a field without value is absent
    /// and takes its default.
    rows: Vec<Row>,
}

/// Output of `set_data_rows`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct RowsSet {
    #[serde(flatten)]
    state: RowsState,
    /// Columns of the given rows that name no template field; dropped.
    ignored: Vec<String>,
}

/// Returns the index of the 1-based row number `row`.
fn row_index(row: usize) -> Res<usize> {
    row.checked_sub(1)
        .ok_or_else(|| ToolError::Mcp("Invalid data row 0, expected 1 or above".to_owned()))
}

/// Output of `measure_labels`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct MeasureOutcome {
    /// One entry per data row, in order.
    labels: Vec<MeasuredRow>,
}

/// Layout of one data row's label.
#[derive(Serialize, schemars::JsonSchema)]
pub struct MeasuredRow {
    /// 1-based data row number.
    row: usize,
    /// Label length along the feed in mm, margins included; absent when
    /// the row cannot render.
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<f64>,
    /// Resolved box of every element in mm, depth-first in draw order, in
    /// label coordinates: `x` along the feed from the end of the leading
    /// margin, `y` across from the top of the printable area (the
    /// coordinates of top-level positions).
    bounds: Vec<ElementBounds>,
    /// Required fields the row has no value for; `length` and `bounds`
    /// then hold for their placeholder text, and the row does not print.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    missing: Vec<String>,
    /// Why the row cannot render, e.g. a label longer than the printer
    /// takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Output of `open_template`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct Opened {
    /// Document id for the other tools.
    doc: DocId,
    /// The document was open already, unchanged since its last load or
    /// save; nothing was read from the file.
    already_open: bool,
    summary: TemplateSummary,
}

/// Overview of a template; get_template returns all of it.
#[derive(Serialize, schemars::JsonSchema)]
pub struct TemplateSummary {
    name: String,
    media: Media,
    fields: Vec<FieldSummary>,
    /// Every element of the tree, depth-first in draw order.
    elements: Vec<ElementSummary>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct FieldSummary {
    name: String,
    when_missing: WhenMissing,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ElementSummary {
    id: String,
    /// Element kind: text, barcode, qr, image, frame or line.
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    /// Id of the frame holding the element; absent at the top level.
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
}

impl TemplateSummary {
    fn of(t: &Template) -> Self {
        Self {
            name: t.name.clone(),
            media: t.media.clone(),
            fields: t
                .fields
                .iter()
                .map(|f| FieldSummary {
                    name: f.name.clone(),
                    when_missing: f.when_missing.clone(),
                })
                .collect(),
            elements: t
                .walk()
                .map(|n| ElementSummary {
                    id: n.element.id().to_owned(),
                    kind: n.element.kind().type_name().to_owned(),
                    name: n.element.name().map(str::to_owned),
                    parent: n.parent.map(str::to_owned),
                })
                .collect(),
        }
    }
}

/// Output of `new_template`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct Created {
    doc: DocId,
    /// Printable area; absent for a tape size the device does not
    /// support.
    #[serde(skip_serializing_if = "Option::is_none")]
    layout: Option<LayoutFacts>,
}

/// Output of `get_template`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct TemplateRead {
    doc: DocId,
    /// Pass as `expected_revision` to apply_commands.
    revision: u64,
    template: Template,
    /// Printable area; absent for media no printer profile supports.
    #[serde(skip_serializing_if = "Option::is_none")]
    layout: Option<LayoutFacts>,
    /// Element ids the user selected; only for the editor document.
    #[serde(skip_serializing_if = "Option::is_none")]
    selection: Option<Vec<String>>,
}

/// Output of `apply_commands`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct Applied {
    /// Ids of the elements the commands added, in draw order; of a new
    /// subtree (a frame with its children) only its root.
    new_element_ids: Vec<String>,
    /// Validation issues after the change.
    issues: Vec<Issue>,
    /// New revision of the document.
    revision: u64,
}

/// Output of `show_in_editor`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct Shown {
    /// Document now in the editor window.
    editor: DocId,
    /// Previous editor document, now closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    closed: Option<DocId>,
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

/// Returns the catalogue entry of a PWG media name.
fn page_size_info(pwg: &str) -> Option<PageSizeInfo> {
    let size = PageSize::from_pwg(pwg).ok()?;
    Some(PageSizeInfo {
        name: page_display_name(pwg)?,
        pwg_name: pwg.to_owned(),
        width_mm: size.width_mm(),
        height_mm: size.height_mm(),
    })
}

/// Media `new_template` creates.
enum NewMedia {
    /// Tape of this size in mm.
    Tape(f64),
    Page(PageMedia),
    LabelSheet(LabelSheetMedia),
}

impl NewMedia {
    /// Reads the media of `p`. Fails unless `p` names exactly one, and for
    /// values that do not apply to it.
    fn of(p: &NewParams) -> Res<Self> {
        let invalid = |m: &str| Err(ToolError::Mcp(format!("Invalid arguments: {m}")));
        match (p.size, &p.page_size, &p.label_sheet) {
            (Some(_), None, None) if p.output.is_some() => {
                invalid("`output` needs `page_size` or `label_sheet`, tape always prints raster")
            }
            (Some(size), None, None) => Ok(Self::Tape(size)),
            (None, Some(size), None) => {
                page_media(size, p.landscape.unwrap_or(false), p.resolution, p.output)
                    .map(Self::Page)
            }
            (None, None, Some(_)) if p.landscape.is_some() => {
                invalid("`landscape` needs `page_size`, use `label_sheet.landscape`")
            }
            (None, None, Some(NewLabelSheet::Grid(sheet))) => {
                let page = page_media(&sheet.page_size, sheet.landscape, p.resolution, p.output)?;
                sheet.media(&page).map(Self::LabelSheet)
            }
            (None, None, Some(NewLabelSheet::Preset(named))) => {
                let layout =
                    get_preset(&named.preset)?.ok_or_else(|| unknown_preset(&named.preset))?;
                // The paper checks resolution and output; the layout then
                // replaces its size.
                let page = page_media("A4", false, p.resolution, p.output)?;
                Ok(Self::LabelSheet(page.to_label_sheet().with_layout(&layout)))
            }
            _ => invalid("give exactly one of `size`, `page_size` and `label_sheet`"),
        }
    }
}

impl LabelSheetParams {
    /// Returns the label sheet on the paper of `page`, whose margins are the
    /// default label margins.
    fn media(&self, page: &PageMedia) -> Res<LabelSheetMedia> {
        let default = page.to_label_sheet();
        let count = |name: &str, given: Option<u32>, default: NonZeroU32| match given {
            Some(v) => NonZeroU32::new(v).ok_or_else(|| {
                ToolError::Mcp(format!(
                    "Invalid `label_sheet.{name}` 0, expected 1 or above"
                ))
            }),
            None => Ok(default),
        };
        let media = LabelSheetMedia {
            columns: count("columns", self.columns, default.columns)?,
            rows: count("rows", self.rows, default.rows)?,
            gap: self.gap,
            sheet_margins: self.sheet_margins,
            label_margins: self.label_margins.unwrap_or(default.label_margins),
            paper: default.paper,
        };
        let sides = |m: &Padding| {
            [
                ("left", m.left),
                ("right", m.right),
                ("top", m.top),
                ("bottom", m.bottom),
            ]
        };
        let lengths = [("gap", "x", media.gap.x), ("gap", "y", media.gap.y)]
            .into_iter()
            .chain(sides(&media.sheet_margins).map(|(side, v)| ("sheet_margins", side, v)))
            .chain(sides(&media.label_margins).map(|(side, v)| ("label_margins", side, v)));
        for (name, key, v) in lengths {
            if !(v.is_finite() && v >= 0.0) {
                return Err(ToolError::Mcp(format!(
                    "Invalid `label_sheet.{name}.{key}` {}, expected 0 or above",
                    format_mm(v)
                )));
            }
        }
        for axis in [Axis::X, Axis::Y] {
            let (name, label) = (axis.size_name(), media.label_size(axis));
            if label <= 0.0 {
                return Err(ToolError::Mcp(format!(
                    "Missing space for labels across {name}: `label_sheet.sheet_margins` and `label_sheet.gap` cover sheet {name} {} mm",
                    format_mm(media.paper.outer(axis))
                )));
            }
            if media.usable_size(axis) <= 0.0 {
                return Err(ToolError::Mcp(format!(
                    "Missing usable area in label: `label_sheet.label_margins` across {name} {} mm, label {name} {} mm",
                    format_mm(media.label_margins.across(axis)),
                    format_mm(label)
                )));
            }
        }
        Ok(media)
    }
}

fn unknown_preset(name: &str) -> ToolError {
    ToolError::Mcp(format!(
        "Unknown label sheet preset `{}`: see list_label_sheet_presets",
        name.trim()
    ))
}

/// Returns the label sheet media of document `doc`, or the error of a
/// document with other media.
fn sheet_media(ws: &Workspace, id: &DocId) -> Res<LabelSheetMedia> {
    ws.template(id)?
        .media
        .as_label_sheet()
        .cloned()
        .ok_or_else(|| ToolError::Mcp("Invalid document: media is not a `label_sheet`".to_owned()))
}

/// Output of `list_label_sheet_presets`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct SheetPresetList {
    /// Presets sorted by name.
    presets: Vec<SheetPresetInfo>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct SheetPresetInfo {
    name: String,
    layout: SheetGridLayout,
}

/// Parameters of `save_label_sheet_preset`.
#[derive(Deserialize, schemars::JsonSchema)]
pub struct SavePresetParams {
    /// Document id from list_documents, or `editor`; its media is a
    /// `label_sheet`.
    doc: String,
    /// Name of the preset: free text, trimmed, no control characters.
    name: String,
    /// Replaces a preset of the same name. Default false: an existing name
    /// is an error.
    #[serde(default)]
    replace: bool,
}

/// Output of `save_label_sheet_preset`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct SavedPreset {
    /// Name as stored, trimmed.
    name: String,
    /// A preset of this name existed and was replaced.
    replaced: bool,
    layout: SheetGridLayout,
}

/// Parameters of `delete_label_sheet_preset`.
#[derive(Deserialize, schemars::JsonSchema)]
pub struct DeletePresetParams {
    /// Name from list_label_sheet_presets.
    name: String,
}

/// Output of `delete_label_sheet_preset`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct DeletedPreset {
    name: String,
    /// The layout the preset had.
    layout: SheetGridLayout,
}

/// Parameters of `use_label_sheet_preset`.
#[derive(Deserialize, schemars::JsonSchema)]
pub struct UsePresetParams {
    /// Document id from list_documents, or `editor`; its media is a
    /// `label_sheet`.
    doc: String,
    /// Name from list_label_sheet_presets.
    name: String,
    /// Refuses the change unless the document is at this revision (from
    /// list_documents, get_template or the last apply_commands).
    expected_revision: Option<u64>,
}

/// Output of `use_label_sheet_preset`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct UsedPreset {
    /// Name of the preset applied.
    preset: String,
    /// False when the document had the layout already; nothing applied.
    changed: bool,
    /// Media of the template now.
    media: Media,
    /// Media of the template before the change.
    previous_media: Media,
    /// Printable area of one label.
    layout: LayoutFacts,
    /// Validation issues after the change.
    issues: Vec<Issue>,
    /// Revision of the document now.
    revision: u64,
}

/// Resolves `spec` (common name, PWG name or `<W>x<H>mm`) to page media at
/// `resolution` with `output`, turned to landscape when `landscape`.
fn page_media(
    spec: &str,
    landscape: bool,
    resolution: Option<u32>,
    output: Option<PageOutput>,
) -> Res<PageMedia> {
    let spec = spec.trim();
    let named = common_page_sizes()
        .find(|pwg| page_display_name(pwg).is_some_and(|n| n.eq_ignore_ascii_case(spec)));
    let size = match named {
        Some(pwg) => PageSize::from_pwg(pwg),
        None => PageSize::from_pwg(spec).or_else(|e| {
            spec.strip_suffix("mm")
                .and_then(|d| d.split_once(['x', '×']))
                .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
                .filter(|(w, h): &(f64, f64)| w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0)
                .map(|(w, h)| PageSize::mm(w, h))
                .ok_or(e)
        }),
    }
    .map_err(|_| {
        ToolError::Mcp(format!(
            "Unknown page size `{spec}`: use a name from list_page_sizes, a PWG media name or <W>x<H>mm"
        ))
    })?;
    let resolution = resolution.unwrap_or(DEFAULT_PAGE_RESOLUTION);
    if !(72..=1200).contains(&resolution) {
        return Err(ToolError::Mcp(format!(
            "Unsupported resolution {resolution}, expected 72 to 1200 on paper"
        )));
    }
    let mut paper = PaperSpec::new(size.width_mm(), size.height_mm(), resolution);
    paper.output = output.unwrap_or_default();
    if landscape && !paper.is_landscape() {
        paper = paper.turned();
    }
    Ok(PageMedia {
        paper,
        margins: Padding::uniform(DEFAULT_PAGE_MARGIN_MM),
    })
}

/// Output of `list_documents`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct DocumentList {
    /// Open documents in opening order.
    documents: Vec<DocumentInfo>,
}

/// Output of `list_page_sizes`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct PageSizeList {
    sizes: Vec<PageSizeInfo>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct PageSizeInfo {
    /// Common name, e.g. `A4`, `#10 envelope`.
    name: String,
    /// PWG media name, e.g. `iso_a4_210x297mm`.
    pwg_name: String,
    /// Portrait width in mm.
    width_mm: f64,
    /// Portrait height in mm.
    height_mm: f64,
}

/// Output of `list_tape_products`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct TapeProductList {
    products: Vec<TapeProduct>,
}

/// Output of `list_fonts`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct FontList {
    families: Vec<FontFamily>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct FontFamily {
    /// Name for a text element's `font.family`.
    family: String,
    faces: Vec<FontFace>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct FontFace {
    /// CSS weight, 100 to 900.
    weight: u16,
    italic: bool,
    /// The font licence allows embed_fonts to copy it into a document.
    embeddable: bool,
}

/// Output of `render_preview` besides the image. Sent as text only: some
/// clients show only `structuredContent` when present and would drop the
/// image.
#[derive(Serialize)]
pub struct PreviewInfo {
    /// Label length along the feed in mm; for a page, the sheet's long side;
    /// for a label of a sheet, its size along the sheet's long side.
    length: f64,
    width_px: u32,
    height_px: u32,
    /// Look the image was drawn in: `dots` or `smooth`.
    mode: PreviewMode,
    issues: Vec<Issue>,
    /// Printable area of the document's tape; for a page, the area inside
    /// its margins (`printable_height` down the page, `content_length`
    /// across it), and for a label sheet the same of one label.
    layout: LayoutFacts,
    /// Resolved sizes of text, barcode and QR elements.
    elements: Vec<ElementFacts>,
    /// Resolved box of every element in mm, in label coordinates (as in
    /// measure_labels).
    bounds: Vec<ElementBounds>,
}

/// Output of `render_preview` for a whole sheet besides the image; as text
/// only, like [`PreviewInfo`].
#[derive(Serialize)]
pub struct SheetPreviewInfo {
    /// 1-based number of the sheet shown.
    sheet: usize,
    /// Number of sheets the rows fill.
    sheets: usize,
    /// Number of labels on all sheets, one per row.
    labels: usize,
    /// 1-based numbers of the rows on this sheet.
    rows: Vec<usize>,
    /// Long side of the sheet in mm.
    length: f64,
    width_px: u32,
    height_px: u32,
    /// Look the image was drawn in: `dots` or `smooth`.
    mode: PreviewMode,
    /// Issues of the rows on this sheet.
    issues: Vec<Issue>,
    /// Printable area of one label.
    layout: LayoutFacts,
}

#[tool_router(router = document_router, vis = "pub(crate)")]
impl StripsmithServer {
    #[tool(
        title = "Open label template",
        description = "Opens a label template and returns its document id plus a summary (name, media, fields with when_missing, element ids and types). Accepts a .strip file, a bundle directory or a bare .json template. A document of the same file that is open without unsaved changes is returned instead (`already_open` true; the file is not read again). A document of the file with unsaved changes stays as it is; the file then opens as a new document.",
        output_schema = schema_for_output::<Opened>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn open_template(&self, Parameters(p): Parameters<OpenParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let path = confine(self.root().as_deref(), &p.path)?;
            let mut ws = self.lock();
            let (id, already_open) = match ws.find_unchanged(&path) {
                Some(id) => (id, true),
                None => (ws.open(&path)?, false),
            };
            let summary = TemplateSummary::of(ws.template(&id)?);
            Ok(Opened {
                doc: id,
                already_open,
                summary,
            })
        })())
    }

    #[tool(
        title = "Create label template",
        description = "Creates an empty, unsaved template and returns its document id and the printable area (`layout`: printable_height, printable_dots, resolution). With `size`: laminated Brother P-touch tape of that width at a `resolution` (default: the default printer's). With `page_size` (see list_page_sizes), optionally `landscape`: a page for an ordinary page printer, 5 mm margins, 300 dpi and `output` `vector` by default (`raster` prints a bitmap at `resolution`); its `layout` is the area inside the margins. With `label_sheet` {page_size, landscape?, columns?, rows?, gap? {x, y}, sheet_margins?, label_margins?}, e.g. {\"page_size\":\"A4\",\"columns\":2,\"rows\":7}, or {\"preset\":\"<name>\"} for a saved layout (list_label_sheet_presets; then no other `label_sheet` key): paper for a page printer with a grid of equal labels, 3 x 8 labels without gap and sheet margins and 5 mm label margins by default, `resolution` and `output` as for a page; the template designs one label, its `layout` is the area inside the margins of that label, and each data row prints one label. Give exactly one of `size`, `page_size` and `label_sheet`. Add content with apply_commands; change the media with the `update_media` command.",
        output_schema = schema_for_output::<Created>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn new_template(&self, Parameters(p): Parameters<NewParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let name = p.name.as_deref().unwrap_or("untitled");
            let on_paper = |media: Media| {
                let mut ws = self.lock();
                let id = ws.new_document_on(media, name);
                let layout = ws.layout(&id).ok();
                Ok(Created { doc: id, layout })
            };
            let size = match NewMedia::of(&p)? {
                NewMedia::Tape(size) => size,
                NewMedia::Page(page) => return on_paper(Media::Page(page)),
                NewMedia::LabelSheet(sheet) => return on_paper(Media::LabelSheet(sheet)),
            };
            if !(size > 0.0 && size.is_finite()) {
                return Err(ToolError::Mcp(format!(
                    "Invalid size {size}, expected above 0"
                )));
            }
            let supported = resolutions();
            let resolution = p.resolution.unwrap_or_else(default_dpi);
            if !supported.contains(&resolution) {
                let expected: Vec<String> = supported.iter().map(u32::to_string).collect();
                return Err(ToolError::Mcp(format!(
                    "Unsupported resolution {resolution}, expected {}",
                    expected.join(" or ")
                )));
            }
            let mut ws = self.lock();
            let id = ws.new_document(size, resolution, name)?;
            let layout = ws.layout(&id).ok();
            Ok(Created { doc: id, layout })
        })())
    }

    #[tool(
        title = "Save label template",
        description = "Saves a document. Without `path` it writes to the path the document was opened from or last saved to. `.strip` writes a ZIP bundle, `.json` a bare template (only without assets or fonts), any other path a bundle directory. Returns the path written.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn save_template(&self, Parameters(p): Parameters<SaveParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let path = p
                .path
                .as_deref()
                .map(|s| confine(self.root().as_deref(), s))
                .transpose()?;
            let written = self.lock().save(&Self::doc_id(&p.doc), path.as_deref())?;
            Ok(json!({ "path": written.display().to_string() }))
        })())
    }

    #[tool(
        title = "Close label document",
        description = "Closes a document and discards unsaved changes and its data rows. Refuses the document in the editor window.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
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
        title = "List open label documents",
        description = "Lists open documents with id, name, path, dirty flag, revision, undo/redo availability and the labels of the next undo and redo steps. The document in the editor window has `pinned: true` and `selection`, the element ids the user selected there.",
        output_schema = schema_for_output::<DocumentList>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn list_documents(&self) -> CallToolResult {
        reply_structured(Ok(DocumentList {
            documents: self.lock().list(),
        }))
    }

    #[tool(
        title = "List label templates in folder",
        description = "Lists templates in a directory (not recursive): .strip files, bundle directories with a manifest.json, and .json templates. Returns path and kind (`strip`, `bundle`, `json`).",
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn list_templates(&self, Parameters(p): Parameters<ListTemplatesParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let dir = confine(self.root().as_deref(), &p.dir)?;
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
        title = "Read label template",
        description = "Returns the document's id (`doc`), `revision`, `template` as JSON in the file format described by get_schema `template`, and the printable area (`layout`: printable_height, printable_dots, resolution, and content_length for a fixed length; absent for media no printer profile supports). For the document in the editor window also `selection`, the element ids the user selected there.",
        output_schema = schema_for_output::<TemplateRead>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn get_template(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let ws = self.lock();
            let id = ws.resolve(&Self::doc_id(&p.doc))?;
            let doc = &ws.document(&id)?.document;
            Ok(TemplateRead {
                revision: doc.revision(),
                template: doc.template.clone(),
                layout: ws.layout(&id).ok(),
                selection: (ws.editor() == Some(&id)).then(|| ws.editor_selection().to_vec()),
                doc: id,
            })
        })())
    }

    #[tool(
        title = "Read data rows",
        description = "Returns the data rows of a document: one label is printed per row. For the `editor` document these are the rows of the Data panel, which the user sees and edits and the print dialog prints. Returns `rows` ([{field: value}]; a field without value is absent), the template's `fields` (the possible keys), `row_count`, `shown_row` (1-based; the row shown on the label) and the `revision` of the rows for set_data_rows. Rows are session data beside the template, not saved with it. render_preview, validate, measure_labels and the print tools do not read them: pass these rows in the call.",
        output_schema = schema_for_output::<RowsRead>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn get_data_rows(&self, Parameters(p): Parameters<DocParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let ws = self.lock();
            let id = ws.resolve(&Self::doc_id(&p.doc))?;
            let fields = &ws.template(&id)?.fields;
            Ok(RowsRead {
                fields: fields.iter().map(|f| f.name.clone()).collect(),
                rows: ws.field_rows(&id)?,
                state: RowsState::of(&ws, id)?,
            })
        })())
    }

    #[tool(
        title = "Set data rows",
        description = "Replaces the data rows of a document, or adds rows with `mode` `append`, from `rows` or a CSV/JSON file at `path` (exactly one of them). For the `editor` document the rows appear in the Data panel at once: this is how to add names or other data to the open label. Keys are field names (`fields` of get_data_rows); other columns are dropped and returned as `ignored`, and rows without any value for a field are refused when columns were dropped. Rows have no undo: replacing rows that hold any value needs `expected_revision` from get_data_rows and is refused when the rows changed since; `append` needs none. An error changes nothing. Does not change the template. Returns `revision`, `row_count`, `shown_row` and `ignored`.",
        output_schema = schema_for_output::<RowsSet>(),
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    fn set_data_rows(&self, Parameters(p): Parameters<SetRowsParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let rows = match (p.rows, &p.path) {
                (Some(rows), None) => rows,
                (None, Some(path)) => read_rows(&confine(self.root().as_deref(), path)?)?,
                _ => {
                    return Err(ToolError::Mcp(
                        "Invalid arguments: give either `rows` or `path`".to_owned(),
                    ));
                }
            };
            let mode = p.mode.unwrap_or_default();
            let shown = p.shown_row.map(row_index).transpose()?;
            let mut ws = self.lock();
            let id = ws.resolve(&Self::doc_id(&p.doc))?;
            let current = ws.rows(&id)?;
            match p.expected_revision {
                Some(expected) => current.check_revision(expected)?,
                None if mode == RowsMode::Replace && current.has_values() => {
                    return Err(ToolError::Mcp(
                        "Missing `expected_revision`: data rows hold values, read them with get_data_rows first"
                            .to_owned(),
                    ));
                }
                None => {}
            }
            let fields = &ws.template(&id)?.fields;
            let imported = import_rows(fields, rows)?;
            // Blank rows from misspelled field names would wipe the user's.
            if !imported.ignored.is_empty() && imported.rows.iter().all(Row::is_empty) {
                let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                return Err(ToolError::Mcp(format!(
                    "Unknown columns `{}`, expected template fields `{}`",
                    imported.ignored.join("`, `"),
                    names.join("`, `")
                )));
            }
            ws.edit_rows(&id, |r| {
                match mode {
                    RowsMode::Replace => r.replace(imported.rows),
                    RowsMode::Append => r.append(imported.rows),
                }
                shown.map_or(Ok(()), |i| r.show(i))
            })?;
            Ok(RowsSet {
                state: RowsState::of(&ws, id)?,
                ignored: imported.ignored,
            })
        })())
    }

    #[tool(
        title = "Show data row",
        description = "Shows another data row of a document on the label, as a click on the row in the editor's Data panel does. Changes no values. Returns `revision`, `row_count` and `shown_row`.",
        output_schema = schema_for_output::<RowsState>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn show_data_row(&self, Parameters(p): Parameters<ShowRowParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let row = row_index(p.row)?;
            let mut ws = self.lock();
            let id = ws.resolve(&Self::doc_id(&p.doc))?;
            ws.edit_rows(&id, |r| r.show(row))?;
            RowsState::of(&ws, id)
        })())
    }

    #[tool(
        title = "Save data rows",
        description = "Saves the data rows of a document as a CSV file with one column per template field, like \"Save data\" in the editor; an existing file is overwritten. The template is saved separately with save_template. Returns the path written and `row_count`.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn save_data_rows(&self, Parameters(p): Parameters<SaveRowsParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let path = confine(self.root().as_deref(), &p.path)?;
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
            {
                return Err(ToolError::Mcp(format!(
                    "Invalid path `{}`, expected `.csv`",
                    p.path
                )));
            }
            let id = Self::doc_id(&p.doc);
            let ws = self.lock();
            ws.save_rows(&id, &path)?;
            Ok(json!({
                "path": path.display().to_string(),
                "row_count": ws.rows(&id)?.count(),
            }))
        })())
    }

    #[tool(
        title = "Get template or command schema",
        description = "Returns a JSON Schema: `template` for the template file format, `command` for the commands accepted by apply_commands.",
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn get_schema(&self, Parameters(p): Parameters<SchemaParams>) -> CallToolResult {
        reply(Ok::<_, ToolError>(match p.which {
            SchemaKind::Template => template_schema(),
            SchemaKind::Command => command_schema(),
        }))
    }

    #[tool(
        title = "Edit label template",
        description = "Applies commands to a document as one undo step; all or nothing. `label` names the step in the user's undo history (the server prefixes `AI: `); `expected_revision` refuses the change when the document is at another revision. Returns new_element_ids, validation issues and the new revision. Each command is an object with an `op`. Examples: \
{\"op\":\"add_element\",\"kind\":{\"type\":\"text\",\"content\":\"Hello {{ name }}\",\"size\":14},\"position\":{\"x\":0,\"y\":0},\"size\":{\"width\":30,\"height\":8}} \
adds a text element (kinds: text, barcode, qr, image, frame, line; a rectangle is a frame with a `stroke` or `fill`; `{{ field }}` placeholders need an add_field command; `parent` adds it to a frame, whose children's positions are relative to the frame's top-left corner; a frame with `layout` places its children, which then take no `position`); \
{\"op\":\"set_position\",\"id\":\"text-1\",\"position\":{\"x\":2,\"y\":1}} \
moves an element in a free parent (mm; x along the feed, y across); \
{\"op\":\"set_size\",\"id\":\"text-1\",\"size\":{\"width\":{\"mode\":\"hug\",\"max\":40},\"height\":{\"mode\":\"fill\"}}} \
sets the size rule per axis (a number is fixed mm; hug takes the content size, which needs a numeric font size on a text; fill needs an auto-layout parent); \
{\"op\":\"update_element\",\"id\":\"text-1\",\"properties\":{\"content\":\"New\",\"align\":{\"horizontal\":\"center\"},\"rotation\":90}} \
merges a JSON merge patch into the element's kind (null resets a key); \
{\"op\":\"update_media\",\"properties\":{\"resolution\":360}} \
merges a JSON merge patch into the media (size, resolution, length, margins, material; the printable size of Brother tape follows the size, material and resolution; a `page` takes width, height, margins, resolution and output (`vector` or `raster`), e.g. {\"type\":\"page\",\"width\":210,\"height\":297}; a `label_sheet` takes width, height, resolution and output of the sheet, columns, rows, gap {x, y}, sheet_margins and label_margins {left, right, top, bottom}, e.g. {\"type\":\"label_sheet\",\"width\":210,\"height\":297,\"columns\":3,\"rows\":8}, then {\"columns\":4} or {\"label_margins\":{\"top\":2}} alone; another `type` starts from its defaults and keeps nothing of the old media, so give width, height and, for a label sheet, columns and rows; to turn paper, swap width and height, and on a label sheet also columns and rows, gap x and y); \
{\"op\":\"auto_layout\",\"ids\":[\"text-1\",\"text-2\"]} \
wraps sibling elements in auto-layout frames inferred from their positions (horizontal rows, stacked in a vertical frame). \
Layout-derived values are optional and computed from the label laid out for `row` (default: field defaults) when absent: `placements` of set_layout, ungroup and group_elements, `position` and `size` of move_to_parent, `bounds` of auto_layout. \
Other ops: remove_element, move_element, duplicate_element, group_elements (wraps elements in a frame without outline), ungroup (removes a frame, keeping its children), set_layout, move_to_parent, add_field, set_media, convert_media (changes the media and scales the layout) and more; see get_schema `command`.",
        output_schema = schema_for_output::<Applied>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn apply_commands(&self, Parameters(p): Parameters<ApplyParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            // Agent edits are always labelled, so the user can tell them
            // from their own in the undo history.
            let options = ApplyOptions {
                label: Some(ai_label(p.label.as_deref())),
                expected_revision: p.expected_revision,
                row: p.row,
            };
            let mut ws = self.lock();
            let id = ws.resolve(&Self::doc_id(&p.doc))?;
            let outcome = ws.apply_with(&id, p.commands, options)?;
            let revision = ws.document(&id)?.document.revision();
            Ok(Applied {
                new_element_ids: outcome.new_element_ids,
                issues: outcome.issues,
                revision,
            })
        })())
    }

    #[tool(
        title = "Undo label edit",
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
        title = "Redo label edit",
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
        title = "Add image to label document",
        description = "Copies a local image file into the document under `bundle_path` (`assets/<name>`), replacing an asset of that path. Image elements refer to the asset by `bundle_path`. Not an undo step.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    fn add_asset(&self, Parameters(p): Parameters<AddAssetParams>) -> CallToolResult {
        reply((|| -> Res<_> {
            let file = confine(self.root().as_deref(), &p.file)?;
            let bytes = std::fs::read(&file).map_err(|e| AppError::io(&file, e))?;
            let size = bytes.len();
            self.lock()
                .add_asset(&Self::doc_id(&p.doc), &p.bundle_path, bytes)?;
            Ok(json!({ "bundle_path": p.bundle_path, "bytes": size }))
        })())
    }

    #[tool(
        title = "List fonts",
        description = "Lists available font families with their faces (weight, italic, whether embedding is allowed). Use a family name in a text element's `font.family`.",
        output_schema = schema_for_output::<FontList>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn list_fonts(&self, Parameters(p): Parameters<FontsParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let families = self.lock().fonts(p.search.as_deref(), None)?;
            Ok(FontList {
                families: families
                    .into_iter()
                    .map(|f| FontFamily {
                        faces: f
                            .faces
                            .iter()
                            .map(|face| FontFace {
                                weight: face.weight,
                                italic: face.italic,
                                embeddable: face.embedding.allows_embedding(),
                            })
                            .collect(),
                        family: f.family,
                    })
                    .collect(),
            })
        })())
    }

    #[tool(
        title = "List page sizes",
        description = "Lists the common page sizes for new_template `page_size` and `label_sheet.page_size`: name (`A4`, `Letter`, `#10 envelope`), PWG media name and portrait size in mm. Other sizes work as `custom_<W>x<H>mm_<W>x<H>mm` or `<W>x<H>mm`. The paper a page printer holds and supports, with margins, is in printer_status, and use_printer_paper sets it on a document (printing allowed only). Does not contact a printer.",
        output_schema = schema_for_output::<PageSizeList>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn list_page_sizes(&self) -> CallToolResult {
        reply_structured(Ok::<_, ToolError>(PageSizeList {
            sizes: common_page_sizes().filter_map(page_size_info).collect(),
        }))
    }

    #[tool(
        title = "List label sheet presets",
        description = "Lists the user's saved label sheet layouts, sorted by name: `name` and `layout` (`width`, `height` of the paper in the design view, `columns`, `rows`, `gap` {x, y}, `sheet_margins`, `label_margins`). The same list as the Preset dropdown of the editor's Media panel. Presets are stored per user, apart from templates: a template keeps its own copy of the layout. Resolution and output are not part of a preset.",
        output_schema = schema_for_output::<SheetPresetList>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn list_label_sheet_presets(&self) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let presets = list_presets()?
                .into_iter()
                .map(|(name, layout)| SheetPresetInfo { name, layout })
                .collect();
            Ok(SheetPresetList { presets })
        })())
    }

    #[tool(
        title = "Save label sheet preset",
        description = "Saves the paper size, grid, gap, sheet margins and label margins of a `label_sheet` document under `name`, for the user's other templates; the same as \"Save as preset\" in the editor. Resolution and output are not saved. An existing name is an error unless `replace` is true: ask the user before replacing. Refuses documents with other media and invalid layouts. Changes no document.",
        output_schema = schema_for_output::<SavedPreset>(),
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn save_label_sheet_preset(
        &self,
        Parameters(p): Parameters<SavePresetParams>,
    ) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let layout = {
                let ws = self.lock();
                let id = ws.resolve(&Self::doc_id(&p.doc))?;
                sheet_media(&ws, &id)?.layout()
            };
            let existed = list_presets()?.contains_key(p.name.trim());
            let name = save_preset(&p.name, &layout, p.replace)?;
            Ok(SavedPreset {
                name,
                replaced: existed,
                layout,
            })
        })())
    }

    #[tool(
        title = "Delete label sheet preset",
        description = "Deletes a saved label sheet layout; the same as \"Delete preset\" in the editor. Templates keep their layout. Cannot be undone: `layout` of the result holds what the preset had. Ask the user before deleting.",
        output_schema = schema_for_output::<DeletedPreset>(),
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    fn delete_label_sheet_preset(
        &self,
        Parameters(p): Parameters<DeletePresetParams>,
    ) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let layout = get_preset(&p.name)?.ok_or_else(|| unknown_preset(&p.name))?;
            delete_preset(&p.name)?;
            Ok(DeletedPreset {
                name: p.name.trim().to_owned(),
                layout,
            })
        })())
    }

    #[tool(
        title = "Use label sheet preset",
        description = "Sets the paper size, orientation, grid, gap, sheet margins and label margins of a `label_sheet` document to a saved preset, as one undo step (`AI: Label sheet preset`); the same as choosing the preset in the editor. Keeps the document's `resolution`, `output` and elements. `expected_revision` refuses the change when the document is at another revision. Returns `preset`, `changed` (false when the document had the layout already), `media`, `previous_media`, `layout` (of one label), validation `issues` and the `revision`. Refuses documents with other media and unknown presets. Prints nothing.",
        output_schema = schema_for_output::<UsedPreset>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn use_label_sheet_preset(&self, Parameters(p): Parameters<UsePresetParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let layout = get_preset(&p.name)?.ok_or_else(|| unknown_preset(&p.name))?;
            let mut ws = self.lock();
            let id = ws.resolve(&Self::doc_id(&p.doc))?;
            let previous = sheet_media(&ws, &id)?;
            let previous_media = Media::LabelSheet(previous.clone());
            let (media, commands) = if previous.layout().matches(&layout) {
                (previous_media.clone(), Vec::new())
            } else {
                let media = Media::LabelSheet(previous.with_layout(&layout));
                let command = Command::SetMedia {
                    media: media.clone(),
                };
                (media, vec![command])
            };
            let options = ApplyOptions {
                label: Some(ai_label(Some("Label sheet preset"))),
                expected_revision: p.expected_revision,
                ..ApplyOptions::default()
            };
            let issues = ws.apply_with(&id, commands, options)?.issues;
            Ok(UsedPreset {
                preset: p.name.trim().to_owned(),
                changed: media != previous_media,
                media,
                previous_media,
                layout: ws.layout(&id)?,
                issues,
                revision: ws.revision(&id)?,
            })
        })())
    }

    #[tool(
        title = "List tape products",
        description = "Lists tape products by order code (built-in P-touch tape list plus the user's tapes.toml): code, family, width_mm, media (the material type), tape_color, text_color, variant (strong_adhesive, security), length_m. Search matches code, width, media and colours. Use a product's values as a template's media: `size`, `material` {type, color, text_color}. Does not contact the printer.",
        output_schema = schema_for_output::<TapeProductList>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn list_tape_products(&self, Parameters(p): Parameters<TapeProductsParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            Ok(TapeProductList {
                products: stripsmith_app::list_tapes(p.search.as_deref())?,
            })
        })())
    }

    #[tool(
        title = "Embed fonts in label document",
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
        title = "Render label preview",
        description = "Renders the label (for page media, the page; for label_sheet media, one label, or with `sheet` a whole sheet) as a PNG image (image content) and returns its `length` in mm, pixel size (`width_px`, `height_px`), the look drawn (`mode`: `dots` shows printer dots as printed, `smooth` shows antialiased coverage at the preview scale and is the fast one for large pages; request one with `mode`, default `auto`), render issues (e.g. text that does not fit), the printable area (`layout`), the resolved size of each text, barcode and QR element (`elements`: text size_pt; QR modules, quiet_zone, module_dots, size_mm, inverted; barcode bar_dots, width_mm, min_width_mm, inverted; `inverted` is true on tape darker than its ink) and the resolved box of every element (`bounds`: element_id, bounds {x, y, width, height} in mm, label coordinates). `data` binds template fields; the document's own data rows take no part (see get_data_rows). A required field without a value does not stop the preview: text shows the placeholder (`{{ name }}`), codes and images stay blank, a red frame marks each affected element, and `issues` has a `missing_value` error for it; printing refuses such a row. `sheet` {rows?, number?}, for label_sheet media only, shows sheet `number` (default 1) with one label per row in the places they print in, and returns `sheet`, `sheets` (how many the rows fill), `labels` (on all sheets), `rows` (row numbers on this sheet), `length`, `width_px`, `height_px`, `mode`, `issues` of those rows and `layout` of one label, without `elements` and `bounds`: measure_labels has the boxes per row. Look at the image after edits.",
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn render_preview(&self, Parameters(p): Parameters<PreviewParams>) -> CallToolResult {
        reply_blocks((|| -> Res<_> {
            let defaults = PreviewRequest::default();
            let id = Self::doc_id(&p.doc);
            let request = PreviewRequest {
                scale: match (p.scale, p.pixels_per_mm) {
                    (Some(_), Some(_)) => {
                        return Err(ToolError::Mcp(
                            "Invalid arguments: `scale` and `pixels_per_mm` exclude each other"
                                .to_owned(),
                        ));
                    }
                    (Some(s), None) => PreviewScale::PerDot(s),
                    (None, Some(v)) => PreviewScale::PerMm(v),
                    (None, None) => defaults.scale,
                },
                mode: p.mode.unwrap_or(defaults.mode),
                overlays: p.overlays.unwrap_or(defaults.overlays),
            };
            let image = |png: &[u8]| ContentBlock::image(STANDARD.encode(png), "image/png");
            if let Some(sheet) = p.sheet {
                if p.data.is_some() {
                    return Err(ToolError::Mcp(
                        "Invalid arguments: `data` and `sheet` exclude each other, use `sheet.rows`"
                            .to_owned(),
                    ));
                }
                let index = sheet.number.checked_sub(1).ok_or_else(|| {
                    ToolError::Mcp("Invalid `sheet.number` 0, expected 1 or above".to_owned())
                })?;
                let out = self.lock().render_sheet_preview(
                    &id,
                    &sheet.rows,
                    index,
                    &SHEET_ALLOCATOR,
                    request,
                )?;
                let info = SheetPreviewInfo {
                    sheet: sheet.number,
                    sheets: out.sheets,
                    labels: out.labels,
                    rows: out.rows,
                    length: out.length_mm,
                    width_px: out.width,
                    height_px: out.height,
                    mode: out.mode,
                    issues: out.issues,
                    layout: out.layout,
                };
                return Ok(vec![image(&out.png), json_content(&info)?]);
            }
            let data = p.data.unwrap_or_default();
            let out = self.lock().render_preview(&id, &data, request)?;
            let info = PreviewInfo {
                length: out.length_mm,
                width_px: out.width,
                height_px: out.height,
                mode: out.mode,
                issues: out.issues,
                layout: out.layout,
                elements: out.facts,
                bounds: out.bounds,
            };
            Ok(vec![image(&out.png), json_content(&info)?])
        })())
    }

    #[tool(
        title = "Measure label layout",
        description = "Resolves the layout of each data row without drawing: hugged text and QR codes take their content size, fill and auto-layout frames place their children. Returns per row the label length (`length` in mm) and the resolved box of every element (`bounds`: element_id, bounds {x, y, width, height} in mm, label coordinates: x along the feed from the end of the leading margin, y across from the top of the printable area), or `error` when the row cannot render. A row without a value for a required field names it in `missing`; its length and bounds hold for the placeholder text. Same values as render_preview and printing use. For page media `length` is the sheet's long side (the feed length), and x runs across the page, y down it as in the design view. For label_sheet media each row is one label: `length` is its size along the sheet's long side, and x and y start inside the margins of the label.",
        output_schema = schema_for_output::<MeasureOutcome>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn measure_labels(&self, Parameters(p): Parameters<MeasureParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let rows = p.rows.unwrap_or_default();
            let measured = self.lock().measure_labels(&Self::doc_id(&p.doc), &rows)?;
            let labels = measured
                .into_iter()
                .enumerate()
                .map(|(i, m)| match m {
                    Ok(m) => MeasuredRow {
                        row: i + 1,
                        length: Some(m.length),
                        bounds: m.bounds,
                        missing: m.missing,
                        error: None,
                    },
                    Err(e) => MeasuredRow {
                        row: i + 1,
                        length: None,
                        bounds: Vec::new(),
                        missing: Vec::new(),
                        error: Some(e.to_string()),
                    },
                })
                .collect();
            Ok(MeasureOutcome { labels })
        })())
    }

    #[tool(
        title = "Check label template",
        description = "Checks a document: template validation against the device and an optional loaded `tape` cassette ({size, material {type, color, text_color}}), missing assets, and a render of each data row. Returns `issues` (severity, code, element id, row; `missing_value` for a required field without a value, per affected element) and, per data row that rendered, the resolved element sizes (`rows[].elements`, as in render_preview).",
        output_schema = schema_for_output::<ValidateOutcome>(),
        annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    fn validate(&self, Parameters(p): Parameters<ValidateParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let rows = p.data.unwrap_or_default();
            Ok(self
                .lock()
                .validate(&Self::doc_id(&p.doc), &rows, p.tape.as_ref())?)
        })())
    }
}

/// Tools of a host with an editor window; registered with
/// [`crate::ServerOptions::host_editor`].
#[tool_router(router = editor_router, vis = "pub(crate)")]
impl StripsmithServer {
    #[tool(
        title = "Show document in editor window",
        description = "Moves the document into the user's editor window, e.g. after new_template or open_template; it becomes the `editor` document. Refused while the window's document has unsaved changes: ask the user to save or discard them. The previous (saved) document closes, and its data rows go with it: refused while they hold values unless `discard_data_rows` is true; keep them with save_data_rows first or ask the user. The window shows the data rows of the new document. Returns the document now shown (`editor`) and the closed one (`closed`).",
        output_schema = schema_for_output::<Shown>(),
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    fn show_in_editor(&self, Parameters(p): Parameters<ShowParams>) -> CallToolResult {
        reply_structured((|| -> Res<_> {
            let mut ws = self.lock();
            let previous = ws.editor().cloned();
            let target = ws.resolve(&Self::doc_id(&p.doc))?;
            if let Some(prev) = previous.as_ref().filter(|prev| **prev != target)
                && !p.discard_data_rows
                && ws.rows(prev)?.has_values()
            {
                return Err(ToolError::Mcp(
                    "Editor document has data rows: save them with save_data_rows, then pass `discard_data_rows`"
                        .to_owned(),
                ));
            }
            ws.show_in_editor(&target)?;
            let closed = previous.filter(|prev| *prev != target);
            Ok(Shown {
                editor: target,
                closed,
            })
        })())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_label_adds_prefix_once() {
        assert_eq!(ai_label(Some("nudge")), "AI: nudge");
        assert_eq!(ai_label(Some("  AI: nudge ")), "AI: nudge");
        assert_eq!(ai_label(Some("ai:nudge")), "ai:nudge");
        assert_eq!(ai_label(Some("Aim text")), "AI: Aim text");
        assert_eq!(ai_label(Some("  ")), AI_EDIT_LABEL);
        assert_eq!(ai_label(None), AI_EDIT_LABEL);
        assert_eq!(ai_label(Some("é")), "AI: é");
    }
}
