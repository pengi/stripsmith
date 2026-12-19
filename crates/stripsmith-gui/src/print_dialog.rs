//! Print dialog: rows to print, preview strip, cut mode, chain printing,
//! tape check and the print job on a background thread. For a page
//! printer: rows, previews of the pages or whole label sheets, the paper
//! check and its override.
//!
//! Nothing is sent before the user presses Print. The job prints a
//! snapshot of the document (`Workspace::print_snapshot`), so the shared
//! workspace stays unlocked while the printer is contacted.
//!
//! The job's result shows as toasts: a printed job as an ok toast, and the
//! dialog closes; a refused or failed job as an error toast, and the
//! dialog stays open with its tape check. The job's warnings and issues
//! show as one warning toast either way.

use std::sync::Arc;

use eframe::egui::{self, Color32, Id, Modal, RichText, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use egui_phosphor::regular as icon;
use stripsmith_app::{
    Completion, DocId, PageJob, PagePlan, PaperMedia, PrintOptions, PrintOutcome, PrintSnapshot,
    PrintedJob, PrinterKind, PrinterStore, Row, SHEET_ALLOCATOR, TapeCheck, job_warnings,
    plan_page_job, tape_check,
};
use stripsmith_model::{
    LabelSheetMedia, Media, PageOutput, Severity, Template, missing_fields, page_display_name,
};
use stripsmith_printer::error::Mm;
use stripsmith_render::{ComposedSheet, SheetLayout};

use crate::data_panel::{row_hash, rows_hash};
use crate::files::{dialog_frame, primary_button, secondary_button};
use crate::preview::{PreviewImage, Region};
use crate::preview_worker::{Job, LabelsKey, Reply, SceneKey, SheetJob, SheetKey, Slot};
use crate::printer_dialogs::error_with_link;
use crate::printer_panel::{PrinterPanel, paper_text};
use crate::state::Editor;
use crate::task::Task;
use crate::toasts::{Level, Link, Message, Toasts};
use crate::{reference_sheet, sheets, tape_legend, theme};

/// Labels drawn in the preview strip; longer batches show the first ones.
const PREVIEW_LIMIT: usize = 24;
/// Height of a label in the preview strip, points.
const PREVIEW_HEIGHT: f32 = 46.0;
/// Pages drawn in the preview strip: about as many as fit the dialog's
/// width.
const PAGE_PREVIEW_LIMIT: usize = 8;
/// Height of a page in the preview strip, points: tall enough to show
/// where the content sits on the sheet.
const PAGE_PREVIEW_HEIGHT: f32 = 2.0 * PREVIEW_HEIGHT;
/// Height of a label sheet in the preview strip, points: the labels on it
/// stay large enough to tell apart.
const SHEET_PREVIEW_HEIGHT: f32 = 2.0 * PAGE_PREVIEW_HEIGHT;
/// Label sheets drawn in the preview strip.
const SHEET_PREVIEW_LIMIT: usize = 8;

/// Error toast of a job the checks refused; the dialog's tape check
/// shows the reasons.
pub const REFUSED: &str = "[print error]: Refused by tape check, nothing printed";

/// Rows the job prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowChoice {
    All,
    /// The row selected in the data panel.
    Selected,
    /// Rows `from` to `to` of the print dialog, 1-based, inclusive.
    Range,
}

/// Cut between the labels of the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutChoice {
    /// Half cuts: the labels stay on one strip of backing.
    HalfCut,
    /// Full cuts: each label its own piece, padded to the minimum length.
    FullCut,
}

/// Chain printing: what happens after the last label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainPrinting {
    /// Feeds and cuts after the last label; ends an open session.
    Disabled,
    /// Session: the last label stays partly in the printer, so the next
    /// print continues without lead waste.
    Enabled,
}

/// Outcome of a print job.
#[derive(Debug, Clone, PartialEq)]
pub enum JobResult {
    /// Printed; summary in the CLI's words, with the session the job
    /// started or ended.
    Printed(String),
    /// Printed the reference sheet; summary.
    ReferencePrinted(String),
    /// Issues refused the job; nothing was sent.
    Refused,
    /// Library message.
    Failed(String),
}

/// Result of a print job with its warnings and issues.
#[derive(Debug, Clone, PartialEq)]
pub struct JobReport {
    /// Warnings and issues, `[code]: Headline`, in the order they arose.
    pub notes: Vec<String>,
    pub result: JobResult,
    /// Link that requests support for an unsupported printer model.
    pub issue_url: Option<String>,
}

/// State of one picture of the strip, rendered by the preview worker.
enum Drawn<T> {
    Pending,
    Ready(T),
    /// The label, page or sheet cannot render: unchanged library message.
    Failed(String),
}

/// Preview of one label or page.
struct LabelImage {
    image: PreviewImage,
    length_mm: f64,
}

/// Label or page of one data row.
struct RowPreview {
    /// Hash of the row shown.
    row: u64,
    drawn: Drawn<LabelImage>,
}

/// Label sheets of the job.
struct PlacedSheets {
    /// Every sheet that gets a label.
    sheets: Vec<ComposedSheet>,
    /// Pictures of the first sheets, at most [`SHEET_PREVIEW_LIMIT`].
    drawn: Vec<Drawn<PreviewImage>>,
}

/// Pictures of the preview strip.
enum Strip {
    /// The first rows, one label or page each.
    Rows(Vec<RowPreview>),
    /// Whole label sheets.
    Sheets {
        /// Hash of all rows of the job.
        rows: u64,
        /// Library message when the labels have no place on a sheet.
        placed: Result<PlacedSheets, String>,
    },
}

/// Preview strip of the rows to print.
struct Preview {
    doc: DocId,
    revision: u64,
    strip: Strip,
}

impl Preview {
    /// Returns the number of worker slots the strip uses.
    fn slots(&self) -> usize {
        match &self.strip {
            Strip::Rows(rows) => rows.len(),
            Strip::Sheets { placed, .. } => placed.as_ref().map_or(0, |p| p.drawn.len()),
        }
    }

    /// Returns the length of the labels rendered so far, mm.
    fn length_mm(&self) -> f64 {
        let Strip::Rows(rows) = &self.strip else {
            return 0.0;
        };
        rows.iter()
            .map(|r| match &r.drawn {
                Drawn::Ready(l) => l.length_mm,
                Drawn::Pending | Drawn::Failed(_) => 0.0,
            })
            .sum()
    }

    /// Returns the number of label sheets of the job; `None` for other
    /// media and labels without a place.
    fn sheet_count(&self) -> Option<usize> {
        match &self.strip {
            Strip::Rows(_) => None,
            Strip::Sheets { placed, .. } => placed.as_ref().ok().map(|p| p.sheets.len()),
        }
    }

    /// Takes the worker's replies for the pictures still pending.
    fn receive(&mut self, editor: &Editor) {
        match &mut self.strip {
            Strip::Rows(rows) => {
                for (n, shown) in rows.iter_mut().enumerate() {
                    if let Some(reply) = editor.previews.take(Slot::Print(n)) {
                        shown.receive(&self.doc, reply);
                    }
                }
            }
            Strip::Sheets { rows, placed } => {
                let Ok(PlacedSheets { sheets, drawn }) = placed else {
                    return;
                };
                let labels = LabelsKey {
                    doc: self.doc.clone(),
                    revision: self.revision,
                    rows: *rows,
                };
                for (n, (sheet, drawn)) in sheets.iter().zip(drawn).enumerate() {
                    let Some(Reply::Sheet { key, image }) = editor.previews.take(Slot::Print(n))
                    else {
                        continue;
                    };
                    if key.labels == labels && key.sheet == sheet.sheet {
                        *drawn = match image {
                            Ok(image) => Drawn::Ready(image),
                            Err(e) => Drawn::Failed(e),
                        };
                    }
                }
            }
        }
    }
}

impl RowPreview {
    /// Applies `reply` when it shows this row of `doc`.
    fn receive(&mut self, doc: &DocId, reply: Reply) {
        let Reply::Scene { scene, image } = reply else {
            return;
        };
        match &scene.key {
            SceneKey::Document { doc: d, row, .. } if d == doc && *row == self.row => {}
            _ => return,
        }
        self.drawn = match (&scene.built, image) {
            (Err(e), _) => Drawn::Failed(e.clone()),
            (Ok(_), Some(Err(e))) => Drawn::Failed(e),
            (Ok(built), Some(Ok(image))) => Drawn::Ready(LabelImage {
                image,
                length_mm: built.resolved.length_mm,
            }),
            (Ok(_), None) => Drawn::Failed("[canvas error]: Nothing rendered".to_owned()),
        };
    }
}

/// State of the print dialog.
pub struct PrintDialog {
    pub open: bool,
    pub rows: RowChoice,
    pub from: usize,
    pub to: usize,
    pub cut: CutChoice,
    pub chain: ChainPrinting,
    /// "Print on loaded tape anyway": overrides a type or colour mismatch.
    /// Cleared on each opening.
    pub allow_mismatch: bool,
    job: Option<Task<JobReport>>,
    preview: Option<Preview>,
    /// Row count at the last opening; a change resets the range.
    rows_seen: usize,
}

impl Default for PrintDialog {
    fn default() -> Self {
        Self {
            open: false,
            rows: RowChoice::All,
            from: 1,
            to: 1,
            cut: CutChoice::HalfCut,
            chain: ChainPrinting::Disabled,
            allow_mismatch: false,
            job: None,
            preview: None,
            rows_seen: 0,
        }
    }
}

impl PrintDialog {
    /// Opens the dialog; preselects chain printing when a session is open.
    pub fn show_dialog(&mut self, session_open: bool, rows: usize) {
        self.open = true;
        self.allow_mismatch = false;
        if session_open {
            self.chain = ChainPrinting::Enabled;
        }
        if rows != self.rows_seen {
            self.rows_seen = rows;
            self.from = 1;
            self.to = rows.max(1);
        }
    }

    /// Returns whether a job is running.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Starts printing the reference sheet of the open document on the
    /// selected printer, unless a job is running. The job locks the
    /// workspace on its own thread.
    pub fn print_reference_sheet(
        &mut self,
        ctx: &egui::Context,
        editor: &Editor,
        panel: &PrinterPanel,
    ) {
        let Some(printer) = panel.selected.clone().filter(|_| !self.busy()) else {
            return;
        };
        let workspace = Arc::clone(&editor.workspace);
        let (doc, template) = (editor.doc.clone(), editor.template().clone());
        self.job = Some(Task::spawn(ctx, "Printing reference sheet", move || {
            reference_sheet::run_job(&printer, &workspace, &doc, template)
        }));
    }

    /// Collects a finished job and shows its result as toasts; printed
    /// rows close the dialog. Returns whether a job finished.
    pub fn poll(&mut self, toasts: &mut Toasts) -> bool {
        let Some(result) = self.job.as_ref().and_then(Task::poll) else {
            return false;
        };
        self.job = None;
        let report = result.unwrap_or_else(|e| JobReport {
            notes: Vec::new(),
            result: JobResult::Failed(e),
            issue_url: None,
        });
        let notes = Message::warnings(&report.notes);
        match report.result {
            JobResult::Printed(text) => {
                toasts.push(Level::Ok, text);
                toasts.extend(notes);
                self.open = false;
            }
            // The dialog may have opened for another job meanwhile.
            JobResult::ReferencePrinted(text) => {
                toasts.push(Level::Ok, text);
                toasts.extend(notes);
            }
            JobResult::Refused => {
                toasts.extend(notes);
                toasts.push(Level::Error, REFUSED);
            }
            JobResult::Failed(e) => {
                toasts.extend(notes);
                toasts.push_with_link(Level::Error, e, report.issue_url.map(Link::issue));
            }
        }
        true
    }

    /// Returns the (1-based number, index) of the rows the job prints.
    pub fn row_indices(&self, editor: &Editor) -> Vec<usize> {
        let n = editor.rows().count();
        match self.rows {
            RowChoice::All => (0..n).collect(),
            RowChoice::Selected => vec![editor.rows().shown()],
            RowChoice::Range => {
                let from = self.from.max(1);
                let to = self.to.min(n);
                (from.saturating_sub(1)..to).collect()
            }
        }
    }
}

/// Returns why half cuts are unavailable, `None` when they are.
pub fn half_cut_blocker(
    t: &Template,
    profile: Option<&stripsmith_model::DeviceProfile>,
    loaded_media: Option<&stripsmith_model::MaterialType>,
) -> Option<String> {
    if let Some(p) = profile.filter(|p| !p.supports_half_cut) {
        return Some(format!("{} has no half cutter: full cuts only", p.name));
    }
    let tape = match t.media.brother_tape() {
        Ok(tape) => tape,
        Err(e) => return Some(e.to_string()),
    };
    let media = loaded_media.unwrap_or(&tape.common.material.r#type);
    if !media.supports_half_cut() {
        return Some(format!("{media} media takes full cuts only"));
    }
    if !tape.half_cut() {
        return Some("Half cut is off in the template settings".to_owned());
    }
    None
}

/// Formats a printed job like the CLI.
fn printed_text(out: &PrintOutcome, keep: bool) -> String {
    let Some(job) = &out.job else {
        return String::new();
    };
    let job = match job {
        PrintedJob::Tape(j) => j,
        PrintedJob::Page(j) => return page_job_text(j),
    };
    let mut s = format!(
        "Printed {} label{} on {} mm tape",
        job.labels,
        if job.labels == 1 { "" } else { "s" },
        Mm(job.tape_width_mm),
    );
    if job.finished {
        s.push_str(", then fed and cut");
    } else if keep {
        s.push_str(", last label stays in the printer");
    }
    s.push_str(match job.completion {
        Completion::Confirmed => " (completion confirmed)",
        Completion::Unconfirmed => " (completion unconfirmed)",
    });
    s
}

/// Returns `Printed 3 pages on A4 at 300 dpi (job 12, completed)`, for a
/// label sheet `Printed 23 labels on 2 sheets of A4 ...`. Vector output
/// reads `as vector PDF` instead of the resolution.
pub fn page_job_text(j: &PageJob) -> String {
    let how = match j.output {
        PageOutput::Vector => "as vector PDF".to_owned(),
        PageOutput::Raster => format!("at {} dpi", j.dpi),
    };
    format!(
        "Printed {} {how} (job {}, {})",
        j.describe(),
        j.job_id,
        j.state.keyword()
    )
}

/// Choices of a job that depend on the printer's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobMode {
    /// P-touch: half cuts between labels and chain printing.
    Tape {
        half_cut: bool,
        chain: ChainPrinting,
    },
    /// Page printer: one page or sheet label per row, as one job outside
    /// any session.
    Page,
}

/// Returns what one data row prints: a page, or a label on tape or a label
/// sheet.
fn row_noun(media: &Media) -> &'static str {
    match media {
        Media::Page(_) => "page",
        Media::Tape(_) | Media::Label(_) | Media::LabelSheet(_) => "label",
    }
}

/// Runs the job. On tape, chain printing enabled opens a session if
/// needed and prints chained; disabled prints one job ending with feed and
/// cut, and inside an open session that job also ends the session, so no
/// blank finish page follows. A page job prints all rows as one job.
/// `allow_mismatch` prints despite a tape type or colour mismatch, or
/// paper the printer reports as not loaded. Rows with missing required
/// values refuse the job before the printer or its session is touched.
pub fn run_job(
    printer: &str,
    snapshot: PrintSnapshot,
    mode: JobMode,
    allow_mismatch: bool,
) -> JobReport {
    let rows = snapshot.rows.iter().map(|(n, row)| (*n, row));
    let missing = missing_values(&snapshot.template, rows);
    if !missing.is_empty() {
        // Before `start`, so a refused job opens no session.
        return JobReport {
            notes: missing,
            result: JobResult::Refused,
            issue_url: None,
        };
    }
    let mut notes = Vec::new();
    let mut started = false;
    let fail = |notes: Vec<String>, e: stripsmith_app::AppError| JobReport {
        notes,
        result: JobResult::Failed(e.to_string()),
        issue_url: e.issue_url(),
    };
    let mut opts = PrintOptions {
        device: None,
        no_half_cut: true,
        auto: true,
        finish: false,
        allow_tape_mismatch: allow_mismatch,
    };
    let mut keep = false;
    if let JobMode::Tape { half_cut, chain } = mode {
        opts.no_half_cut = !half_cut;
        let session_open = match PrinterStore::unlocked(printer).load() {
            Ok(s) => s.session.is_some(),
            Err(e) => return fail(notes, e),
        };
        match chain {
            ChainPrinting::Enabled => match stripsmith_app::start(Some(printer)) {
                Ok(out) => {
                    notes.extend(out.warnings.iter().map(ToString::to_string));
                    started = out.already_active.is_none();
                    opts.auto = false;
                    keep = true;
                }
                Err(e) => {
                    notes.extend(e.notes.iter().map(ToString::to_string));
                    return fail(notes, e.error);
                }
            },
            ChainPrinting::Disabled if session_open => {
                opts.auto = false;
                opts.finish = true;
            }
            ChainPrinting::Disabled => {}
        }
    }
    let out = match snapshot.print(Some(printer), &opts) {
        Ok(out) => out,
        Err(e) => {
            notes.extend(e.notes.iter().map(ToString::to_string));
            return fail(notes, e.error);
        }
    };
    notes.extend(out.notes.iter().map(ToString::to_string));
    if out.job.is_none() {
        return JobReport {
            notes,
            result: JobResult::Refused,
            issue_url: None,
        };
    }
    let mut text = printed_text(&out, keep);
    if started {
        text.push_str("; session started");
    }
    if let Some(s) = out.job.as_ref().and_then(|j| j.ended_session()) {
        text.push_str(&format!(
            "; session finished, {} labels in {} jobs",
            s.labels_printed, s.jobs
        ));
    }
    JobReport {
        notes,
        result: JobResult::Printed(text),
        issue_url: None,
    }
}

/// Starts the job for the dialog's choices.
fn start_job(
    ctx: &egui::Context,
    editor: &mut Editor,
    panel: &PrinterPanel,
    d: &mut PrintDialog,
    mode: JobMode,
) {
    let Some(printer) = panel.selected.clone() else {
        return;
    };
    editor.commit_pending();
    let rows: Vec<(usize, Row)> = d
        .row_indices(editor)
        .into_iter()
        .map(|i| (i + 1, editor.rows().rows()[i].clone()))
        .collect();
    let snapshot = editor.ws().print_snapshot(&editor.doc, rows);
    let snapshot = match snapshot {
        Ok(s) => s,
        Err(e) => {
            editor.report(e);
            return;
        }
    };
    let n = snapshot.rows.len();
    let allow = d.allow_mismatch;
    let what = row_noun(&snapshot.template.media);
    d.job = Some(Task::spawn(
        ctx,
        format!("Printing {n} {what}{}", if n == 1 { "" } else { "s" }),
        move || run_job(&printer, snapshot, mode, allow),
    ));
}

/// Queues the preview strip on the preview worker when the rows or the
/// document changed, and takes the pictures rendered since the last frame.
fn refresh_preview(ctx: &egui::Context, editor: &Editor, d: &mut PrintDialog, indices: &[usize]) {
    let info = editor.info();
    let media = &editor.template().media;
    let data = editor.rows().rows();
    let rows = || indices.iter().map(|i| &data[*i]);
    // Pages and sheets on paper show larger than labels on tape.
    let (limit, height) = if media.paper().is_some() {
        (PAGE_PREVIEW_LIMIT, PAGE_PREVIEW_HEIGHT)
    } else {
        (PREVIEW_LIMIT, PREVIEW_HEIGHT)
    };
    if let Some(p) = d
        .preview
        .as_mut()
        .filter(|p| p.doc == info.id && p.revision == info.revision)
    {
        // The revision fixes the media, and with it the kind of strip.
        let current = match &p.strip {
            Strip::Rows(shown) => rows()
                .take(limit)
                .map(row_hash)
                .eq(shown.iter().map(|r| r.row)),
            Strip::Sheets { rows: hash, .. } => rows_hash(rows()) == *hash,
        };
        if current {
            p.receive(editor);
            return;
        }
    }
    // A picture fits the strip's height; its width follows.
    let size = |height: f32| vec2(f32::INFINITY, height * ctx.pixels_per_point());
    let (strip, jobs) = match media {
        Media::LabelSheet(sheet) => {
            let rows: Arc<[Row]> = rows().cloned().collect();
            let key = LabelsKey {
                doc: info.id.clone(),
                revision: info.revision,
                rows: rows_hash(rows.iter()),
            };
            sheet_strip(sheet, &key, &rows, size(SHEET_PREVIEW_HEIGHT))
        }
        Media::Tape(_) | Media::Label(_) | Media::Page(_) => {
            let (shown, jobs) = rows()
                .take(limit)
                .map(|row| {
                    let shown = RowPreview {
                        row: row_hash(row),
                        drawn: Drawn::Pending,
                    };
                    let job = Job::Document {
                        doc: info.id.clone(),
                        revision: info.revision,
                        data: row.clone(),
                        region: Some(Region::Fit { size: size(height) }),
                    };
                    (shown, job)
                })
                .unzip();
            (Strip::Rows(shown), jobs)
        }
    };
    let mut preview = Preview {
        doc: info.id,
        revision: info.revision,
        strip,
    };
    let before = d.preview.as_ref().map_or(0, Preview::slots);
    for n in jobs.len()..before {
        editor.previews.cancel(Slot::Print(n));
    }
    for (n, job) in jobs.into_iter().enumerate() {
        editor.previews.submit(Slot::Print(n), job);
    }
    preview.receive(editor);
    d.preview = Some(preview);
}

/// Places the job's `rows`, identified by `key`, on sheets of `media` as the
/// print does. Returns the strip and the worker jobs of its pictures.
fn sheet_strip(
    media: &LabelSheetMedia,
    key: &LabelsKey,
    rows: &Arc<[Row]>,
    size: Vec2,
) -> (Strip, Vec<Job>) {
    let composed = SheetLayout::new(media, media.paper.resolution)
        .and_then(|layout| layout.compose(rows.len(), &SHEET_ALLOCATOR));
    let (placed, jobs) = match composed {
        Ok(sheets) => {
            let jobs: Vec<Job> = sheets
                .iter()
                .take(SHEET_PREVIEW_LIMIT)
                .map(|sheet| {
                    Job::Sheet(SheetJob {
                        key: SheetKey {
                            labels: key.clone(),
                            sheet: sheet.sheet,
                        },
                        media: Box::new(media.clone()),
                        sheet: sheet.clone(),
                        rows: Arc::clone(rows),
                        size,
                    })
                })
                .collect();
            let drawn = jobs.iter().map(|_| Drawn::Pending).collect();
            (Ok(PlacedSheets { sheets, drawn }), jobs)
        }
        Err(e) => (Err(e.to_string()), Vec::new()),
    };
    let strip = Strip::Sheets {
        rows: key.rows,
        placed,
    };
    (strip, jobs)
}

/// Draws the preview strip of `total` rows: labels side by side, cut marks
/// between them and after the last one; pages and sheets side by side
/// without marks.
fn preview_strip(ui: &mut Ui, d: &PrintDialog, total: usize, mode: JobMode, media: &Media) {
    let Some(preview) = &d.preview else {
        return;
    };
    match &preview.strip {
        Strip::Rows(rows) => row_strip(ui, rows, total, mode, media),
        Strip::Sheets {
            placed: Ok(placed), ..
        } => strip_area(ui, SHEET_PREVIEW_HEIGHT, |ui| {
            // Room for the outline of the first sheet.
            ui.add_space(1.0);
            for (sheet, drawn) in placed.sheets.iter().zip(&placed.drawn) {
                let name = format!(
                    "Sheet {}, {}",
                    sheet.sheet + 1,
                    sheets::counted(sheet.labels.len(), "label")
                );
                picture(ui, drawn, |i| i, SHEET_PREVIEW_HEIGHT, true, &name);
                ui.add_space(8.0);
            }
            more(ui, placed.sheets.len() - placed.drawn.len());
        }),
        Strip::Sheets { placed: Err(e), .. } => {
            let p = theme::current(ui);
            ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
        }
    }
}

/// Shows `contents` side by side in a horizontal scroll area for pictures
/// of `height` points.
fn strip_area(ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::horizontal()
        .id_salt("print-preview")
        .max_height(height + 22.0)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                contents(ui);
            });
        });
}

/// Shows how many pictures the strip leaves out.
fn more(ui: &mut Ui, hidden: usize) {
    if hidden > 0 {
        let p = theme::current(ui);
        ui.add_space(6.0);
        ui.label(RichText::new(format!("+{hidden} more")).color(p.text_weak));
    }
}

/// Draws one picture of the strip `height` points high, or an icon while
/// it is pending or failed. `edge` outlines it: white paper needs an edge on
/// a light dialog.
fn picture<T>(
    ui: &mut Ui,
    drawn: &Drawn<T>,
    image: impl FnOnce(&T) -> &PreviewImage,
    height: f32,
    edge: bool,
    name: &str,
) {
    let p = theme::current(ui);
    match drawn {
        Drawn::Ready(shown) => {
            let image = image(shown);
            let size = image.window.size();
            let w = size.x * height / size.y;
            let r = ui.add(
                egui::Image::new((image.texture.id(), vec2(w, height)))
                    .bg_fill(Color32::WHITE)
                    .alt_text(name),
            );
            if edge {
                ui.painter().rect_stroke(
                    r.rect,
                    0.0,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Outside,
                );
            }
            r.on_hover_text(name);
        }
        Drawn::Failed(e) => {
            ui.add_sized(
                [60.0, height],
                egui::Label::new(RichText::new(icon::WARNING).color(p.error_text)),
            )
            .on_hover_text(e);
        }
        Drawn::Pending => {
            ui.add_sized(
                [60.0, height],
                egui::Label::new(RichText::new(icon::HOURGLASS).color(p.text_weak)),
            );
        }
    }
}

/// Draws the labels or pages of the first rows.
fn row_strip(ui: &mut Ui, rows: &[RowPreview], total: usize, mode: JobMode, media: &Media) {
    let p = theme::current(ui);
    let (height, edge) = match mode {
        JobMode::Tape { .. } => (PREVIEW_HEIGHT, false),
        JobMode::Page => (PAGE_PREVIEW_HEIGHT, true),
    };
    let what = match media {
        Media::Page(_) => "Page",
        Media::Tape(_) | Media::Label(_) | Media::LabelSheet(_) => "Label",
    };
    strip_area(ui, height, |ui| {
        for (i, row) in rows.iter().enumerate() {
            let name = format!("{what} {}", i + 1);
            picture(ui, &row.drawn, |l| &l.image, height, edge, &name);
            let last = i + 1 == rows.len();
            match mode {
                JobMode::Tape { half_cut, chain } => cut_mark(
                    ui,
                    &p,
                    if last { false } else { half_cut },
                    !last || chain == ChainPrinting::Disabled,
                ),
                JobMode::Page => ui.add_space(8.0),
            }
        }
        more(ui, total - rows.len());
        if let JobMode::Tape {
            chain: ChainPrinting::Enabled,
            ..
        } = mode
        {
            ui.add_space(6.0);
            ui.label(RichText::new(icon::ARROW_LINE_RIGHT).color(p.text_weak))
                .on_hover_text("Last label stays in the printer");
        }
    });
}

/// Returns what a job of `n` rows prints on paper, e.g. `3 pages, A4
/// portrait` or `23 labels on 2 sheets, A4 portrait`.
fn paper_job_text(template: &Template, preview: Option<&Preview>, n: usize) -> String {
    let media = &template.media;
    let count = match preview.and_then(Preview::sheet_count) {
        Some(sheets) => sheets::labels_on_sheets(n, sheets),
        None => sheets::counted(n, row_noun(media)),
    };
    match media.paper() {
        Some(paper) => format!("{count}, {}", paper_text(paper)),
        None => count,
    }
}

/// Paints a cut mark: dashed for a half cut, solid with scissors for a
/// full cut, nothing when `cut` is false.
fn cut_mark(ui: &mut Ui, p: &theme::Palette, half: bool, cut: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(12.0, PREVIEW_HEIGHT + 16.0), egui::Sense::hover());
    if !cut {
        return;
    }
    let x = rect.center().x;
    let top = rect.top() + 2.0;
    let bottom = top + PREVIEW_HEIGHT - 4.0;
    let color = if half { p.text_weak } else { p.error_text };
    if half {
        let mut y = top;
        while y < bottom {
            ui.painter().line_segment(
                [pos2(x, y), pos2(x, (y + 4.0).min(bottom))],
                Stroke::new(1.2, color),
            );
            y += 7.0;
        }
    } else {
        ui.painter()
            .line_segment([pos2(x, top), pos2(x, bottom)], Stroke::new(1.4, color));
        ui.painter().text(
            pos2(x, rect.bottom() - 7.0),
            egui::Align2::CENTER_CENTER,
            icon::SCISSORS,
            egui::FontId::proportional(11.0),
            color,
        );
    }
}

/// Shows the loaded tape beside the legend, then the refusals the legend
/// does not cover (other validation errors) and the tape warnings.
fn tape_check_text(ui: &mut Ui, p: &theme::Palette, c: &TapeCheck) {
    let spec = c
        .loaded
        .as_ref()
        .ok()
        .map(|l| stripsmith_app::describe_spec(&l.spec));
    match (&c.loaded, spec) {
        (Ok(_), Some(spec)) if !c.refused(false) => {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{}  Ready: {spec}", icon::CHECK_CIRCLE)).color(p.ok),
                )
                .wrap(),
            );
        }
        (Ok(_), Some(spec)) => {
            ui.add(egui::Label::new(format!("Loaded: {spec}")).wrap());
        }
        (Err(e), _) if e.is_overridable() => {
            ui.add(egui::Label::new("Loaded: colours unconfirmed").wrap())
                .on_hover_text(e.to_string());
        }
        (Err(e), _) => {
            ui.add(egui::Label::new(RichText::new(e.to_string()).color(p.error_text)).wrap());
        }
        _ => {}
    }
    let tape_codes = ["tape_mismatch", "tape_attribute_mismatch"];
    for i in c
        .issues
        .iter()
        .filter(|i| i.severity == Severity::Error && !tape_codes.contains(&i.code.as_str()))
    {
        ui.add(egui::Label::new(RichText::new(i.to_string()).color(p.error_text)).wrap());
    }
    for w in &c.warnings {
        ui.add(egui::Label::new(RichText::new(w.to_string()).small().color(p.text_weak)).wrap());
    }
}

/// Shows the dialog's heading and the printer selector.
fn printer_header(ui: &mut Ui, panel: &mut PrinterPanel) {
    let p = theme::current(ui);
    ui.horizontal(|ui| {
        ui.heading("Print");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let names: Vec<String> = panel.config.printers.keys().cloned().collect();
            let mut sel = panel.selected.clone();
            let combo = egui::ComboBox::from_id_salt("print-printer")
                .selected_text(sel.clone().unwrap_or_else(|| "No printer".to_owned()))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for n in &names {
                        ui.selectable_value(&mut sel, Some(n.clone()), n);
                    }
                })
                .response;
            if sel != panel.selected {
                panel.select(sel);
            }
            let label = ui.label(RichText::new("Printer").color(p.text_weak));
            combo.labelled_by(label.id);
        });
    });
}

/// Shows the Rows grid row: all, the selected row, or a range.
fn rows_row(ui: &mut Ui, d: &mut PrintDialog, selected: usize, rows_total: usize) {
    let p = theme::current(ui);
    ui.label(RichText::new("Rows").color(p.text_weak));
    ui.horizontal(|ui| {
        ui.radio_value(&mut d.rows, RowChoice::All, format!("All ({rows_total})"));
        ui.radio_value(
            &mut d.rows,
            RowChoice::Selected,
            format!("Selected (row {})", selected + 1),
        );
        ui.radio_value(&mut d.rows, RowChoice::Range, "Range");
        ui.add_enabled_ui(d.rows == RowChoice::Range, |ui| {
            let from = ui.add(egui::DragValue::new(&mut d.from).range(1..=rows_total.max(1)));
            ui.label("–");
            let to = ui.add(egui::DragValue::new(&mut d.to).range(1..=rows_total.max(1)));
            for (r, name) in [(from, "First row"), (to, "Last row")] {
                ui.ctx().accesskit_node_builder(r.id, |n| n.set_label(name));
            }
        });
    });
    ui.end_row();
}

/// Missing required values of `rows` (row number, row), one error line
/// each.
fn missing_values<'a>(
    template: &Template,
    rows: impl IntoIterator<Item = (usize, &'a Row)>,
) -> Vec<String> {
    rows.into_iter()
        .flat_map(|(n, row)| {
            missing_fields(template, row)
                .into_iter()
                .map(move |f| format!("[data error]: Missing value `{f}` (row {n})"))
        })
        .collect()
}

/// Missing required values of the rows `indices` of the data panel.
fn missing_in_panel(template: &Template, editor: &Editor, indices: &[usize]) -> Vec<String> {
    let rows = editor.rows().rows();
    missing_values(template, indices.iter().map(|&i| (i + 1, &rows[i])))
}

/// Result of the paper check of a page job before printing.
enum PaperCheck {
    /// No status yet, or no printer selected; printing checks the paper.
    Waiting,
    /// The printer cannot be read; printing reports why.
    Unreachable(String),
    /// Paper, resolution and format the job takes, with its warnings.
    /// `needs_override`: the paper is not loaded and prints only with the
    /// override.
    Planned {
        plan: PagePlan,
        warnings: Vec<String>,
        needs_override: bool,
    },
    /// Printing refuses: tape media, a size the printer does not take, or
    /// unloaded paper without the override. `needs_override` as above.
    Refused {
        message: String,
        needs_override: bool,
    },
}

/// Checks the template's paper against the selected page printer's last
/// status, as the job will (`plan_page_job`).
fn paper_check(panel: &PrinterPanel, template: &Template, allow: bool) -> PaperCheck {
    let Some(report) = panel.page_report() else {
        return PaperCheck::Waiting;
    };
    let caps = match &report.capabilities {
        Ok(c) => c,
        Err(e) => return PaperCheck::Unreachable(e.to_string()),
    };
    let name = &report.target.name;
    let media = match PaperMedia::new(&template.media, name) {
        Ok(media) => media,
        Err(e) => {
            return PaperCheck::Refused {
                message: e.to_string(),
                needs_override: false,
            };
        }
    };
    let needs_override = matches!(
        plan_page_job(name, media, caps, false, &mut Vec::new()),
        Err(e) if e.is_overridable()
    );
    let mut warnings = Vec::new();
    match plan_page_job(name, media, caps, allow, &mut warnings) {
        Ok(plan) => PaperCheck::Planned {
            plan,
            warnings: warnings.iter().map(ToString::to_string).collect(),
            needs_override,
        },
        Err(e) => PaperCheck::Refused {
            message: e.to_string(),
            needs_override,
        },
    }
}

/// Shows the dialog for a page printer, or for paper without a printer:
/// rows, page or label count and previews, the paper the job takes, the
/// unloaded paper override, Print.
fn show_page(
    ctx: &egui::Context,
    editor: &mut Editor,
    panel: &mut PrinterPanel,
    d: &mut PrintDialog,
    indices: &[usize],
) {
    let template = editor.template().clone();
    let check = paper_check(panel, &template, d.allow_mismatch);
    let needs_override = matches!(
        check,
        PaperCheck::Planned {
            needs_override: true,
            ..
        } | PaperCheck::Refused {
            needs_override: true,
            ..
        }
    );
    if !needs_override {
        // A tick must not carry over to a later, different mismatch.
        d.allow_mismatch = false;
    }
    let refused = matches!(check, PaperCheck::Refused { .. });
    let missing = missing_in_panel(&template, editor, indices);
    let rows_total = editor.rows().count();
    let mut close = false;
    let mut print = false;
    let modal = Modal::new(Id::unique("print-dialog"))
        .frame(dialog_frame(ctx))
        .show(ctx, |ui| {
            let p = theme::current(ui);
            ui.set_width(600.0);
            printer_header(ui, panel);
            ui.add_space(8.0);
            egui::Grid::new("print-grid")
                .num_columns(2)
                .spacing([14.0, 10.0])
                .show(ui, |ui| rows_row(ui, d, editor.rows().shown(), rows_total));

            ui.add_space(8.0);
            let n = indices.len();
            ui.label(
                RichText::new(paper_job_text(&template, d.preview.as_ref(), n)).color(p.text_weak),
            );
            preview_strip(ui, d, n, JobMode::Page, &template.media);

            ui.add_space(6.0);
            theme::section_heading(ui, "Paper check");
            match &check {
                PaperCheck::Waiting if panel.selected.is_none() => {
                    ui.label(
                        RichText::new("No printer selected: add one in the printer menu")
                            .color(p.warn),
                    );
                }
                PaperCheck::Waiting => {
                    ui.label(
                        RichText::new("Waiting for printer status; printing checks the paper")
                            .color(p.text_weak),
                    );
                }
                PaperCheck::Unreachable(e) => {
                    ui.add(egui::Label::new(RichText::new(e).color(p.warn)).wrap());
                }
                PaperCheck::Planned { plan, warnings, .. } => {
                    let paper = page_display_name(&plan.media.name)
                        .unwrap_or_else(|| plan.media.name.clone());
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}  Ready: {paper} {}",
                                icon::CHECK_CIRCLE,
                                plan.output.describe()
                            ))
                            .color(p.ok),
                        )
                        .wrap(),
                    );
                    for w in warnings {
                        ui.add(egui::Label::new(RichText::new(w).small().color(p.warn)).wrap());
                    }
                }
                PaperCheck::Refused { message, .. } => {
                    ui.add(egui::Label::new(RichText::new(message).color(p.error_text)).wrap());
                }
            }
            if needs_override {
                ui.checkbox(&mut d.allow_mismatch, "Print on loaded paper anyway")
                    .on_hover_text("Prints although the printer reports other paper loaded");
            }
            for m in &missing {
                ui.add(egui::Label::new(RichText::new(m).color(p.error_text)).wrap());
            }
            if let Some(job) = &d.job {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{}…", job.label));
                });
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let can_print = panel.selected.is_some()
                    && d.job.is_none()
                    && n > 0
                    && !refused
                    && missing.is_empty();
                let r = ui
                    .add_enabled_ui(can_print, |ui| primary_button(ui, "Print"))
                    .inner;
                if r.clicked() {
                    print = true;
                }
                if secondary_button(ui, "Close").clicked() {
                    close = true;
                }
            });
        });
    if print {
        start_job(ctx, editor, panel, d, JobMode::Page);
    }
    if close || (modal.should_close() && d.job.is_none()) {
        d.open = false;
    }
}

/// Shows the dialog when open.
pub fn show(
    ctx: &egui::Context,
    editor: &mut Editor,
    panel: &mut PrinterPanel,
    d: &mut PrintDialog,
) {
    if !d.open {
        return;
    }
    let indices = d.row_indices(editor);
    refresh_preview(ctx, editor, d, &indices);
    // Without a printer, the media decides which settings apply.
    let on_paper = match panel.selected_kind() {
        Some(kind) => kind == PrinterKind::Page,
        None => editor.template().media.paper().is_some(),
    };
    if on_paper {
        show_page(ctx, editor, panel, d, &indices);
        return;
    }
    let template = editor.template().clone();
    let profile = panel.profile().or_else(|| editor.profile());
    let loaded_media = panel
        .probe()
        .and_then(|s| s.loaded_tape.as_ref())
        .map(|t| t.material.r#type.clone());
    let blocker = half_cut_blocker(&template, profile.as_ref(), loaded_media.as_ref());
    let checked = match (panel.state_file(), profile.as_ref(), &panel.status) {
        (Some(state), Some(prof), Some(_)) => {
            Some(tape_check(&template, prof, panel.probe(), state))
        }
        _ => None,
    };
    // Media the printer cannot take refuses the job before any tape check.
    let (check, check_error) = match checked {
        Some(Ok(c)) => (Some(c), None),
        Some(Err(e)) => (None, Some(e.to_string())),
        None => (None, None),
    };
    let unsupported = panel.unsupported_model().cloned();
    // Unconfirmed values of the model that apply to this job.
    let model_warnings = match (&check, profile.as_ref()) {
        (Some(c), Some(prof)) => c.loaded.as_ref().map_or_else(
            |_| Vec::new(),
            |l| {
                let half = d.cut == CutChoice::HalfCut && blocker.is_none();
                job_warnings(prof, l, half)
            },
        ),
        _ => Vec::new(),
    };
    let needs_override = check.as_ref().is_some_and(TapeCheck::needs_override);
    if !needs_override {
        // A tick must not carry over to a later, different mismatch.
        d.allow_mismatch = false;
    }
    let refused =
        check_error.is_some() || check.as_ref().is_some_and(|c| c.refused(d.allow_mismatch));
    let missing = missing_in_panel(&template, editor, &indices);
    let rows_total = editor.rows().count();
    let mut close = false;
    let mut print = false;
    let modal = Modal::new(Id::unique("print-dialog")).frame(dialog_frame(ctx)).show(ctx, |ui| {
        let p = theme::current(ui);
        ui.set_width(600.0);
        printer_header(ui, panel);
        ui.add_space(8.0);

        egui::Grid::new("print-grid")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                rows_row(ui, d, editor.rows().shown(), rows_total);

                ui.label(RichText::new("Cut").color(p.text_weak));
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        if blocker.is_some() {
                            d.cut = CutChoice::FullCut;
                        }
                        ui.add_enabled_ui(blocker.is_none(), |ui| {
                            ui.radio_value(&mut d.cut, CutChoice::HalfCut, "Half cut")
                                .on_hover_text("Half cuts between labels: the labels stay on one backing and peel off one by one")
                                .on_disabled_hover_text(blocker.clone().unwrap_or_default());
                        });
                        ui.radio_value(&mut d.cut, CutChoice::FullCut, "Full cut")
                            .on_hover_text("Full cuts between labels: each label its own piece, at least 24.5 mm long");
                    });
                    ui.label(
                        RichText::new("Half cut keeps the labels on one backing; full cut separates them.")
                            .small()
                            .color(p.text_weak),
                    );
                });
                ui.end_row();

                ui.label(RichText::new("Chain printing").color(p.text_weak));
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut d.chain, ChainPrinting::Disabled, "Disabled")
                            .on_hover_text("Feeds and cuts after the last label");
                        ui.radio_value(&mut d.chain, ChainPrinting::Enabled, "Enabled")
                            .on_hover_text("Opens a session if none is open; the last label stays in the printer");
                    });
                    let mut text = "Default: disabled. Enabled keeps the last label partly in the printer, so the next print continues without lead waste; finish the session to cut it.".to_owned();
                    if panel.session_open() && d.chain == ChainPrinting::Disabled {
                        text.push_str(" The open session ends after this print.");
                    }
                    ui.label(RichText::new(text).small().color(p.text_weak));
                });
                ui.end_row();
            });

        ui.add_space(8.0);
        let n = indices.len();
        let preview = d.preview.as_ref();
        let text = match &template.media {
            // The tape check says that the printer does not take them.
            Media::LabelSheet(_) => paper_job_text(&template, preview, n),
            Media::Tape(_) | Media::Label(_) | Media::Page(_) => format!(
                "{}, {} mm of labels",
                sheets::counted(n, "label"),
                Mm(preview.map_or(0.0, Preview::length_mm))
            ),
        };
        ui.label(RichText::new(text).color(p.text_weak));
        let mode = JobMode::Tape {
            half_cut: d.cut == CutChoice::HalfCut,
            chain: d.chain,
        };
        preview_strip(ui, d, n, mode, &template.media);

        ui.add_space(6.0);
        theme::section_heading(ui, "Tape check");
        match &check {
            _ if unsupported.is_some() => {
                if let Some(m) = &unsupported {
                    let e = stripsmith_app::AppError::UnsupportedModel(m.clone());
                    error_with_link(ui, &e.to_string(), e.issue_url().as_deref());
                }
            }
            None if check_error.is_some() => {
                if let Some(e) = &check_error {
                    ui.add(egui::Label::new(RichText::new(e).color(p.error_text)).wrap());
                }
            }
            None if panel.selected.is_none() => {
                ui.label(RichText::new("No printer selected: add one in the printer menu").color(p.warn));
            }
            None => {
                ui.label(RichText::new("Waiting for printer status; printing checks the tape").color(p.text_weak));
            }
            Some(c) => {
                tape_check_text(ui, &p, c);
                tape_legend::show(ui, &c.checks);
                for w in &model_warnings {
                    ui.add(egui::Label::new(RichText::new(w.to_string()).small().color(p.warn)).wrap());
                }
                if needs_override {
                    ui.checkbox(&mut d.allow_mismatch, "Print on loaded tape anyway")
                        .on_hover_text("Prints although the tape type or colour differs from the template");
                }
            }
        }
        for m in &missing {
            ui.add(egui::Label::new(RichText::new(m).color(p.error_text)).wrap());
        }

        if let Some(job) = &d.job {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{}…", job.label));
            });
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let can_print = panel.selected.is_some()
                && unsupported.is_none()
                && d.job.is_none()
                && n > 0
                && !refused
                && missing.is_empty();
            let r = ui
                .add_enabled_ui(can_print, |ui| primary_button(ui, "Print"))
                .inner;
            if r.clicked() {
                print = true;
            }
            if secondary_button(ui, "Close").clicked() {
                close = true;
            }
        });
    });
    if print {
        let mode = JobMode::Tape {
            half_cut: d.cut == CutChoice::HalfCut,
            chain: d.chain,
        };
        start_job(ctx, editor, panel, d, mode);
    }
    if close || (modal.should_close() && d.job.is_none()) {
        d.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{MaterialType, PT_P750W_ID, System, device_profile};

    #[test]
    fn half_cut_availability() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        let profile = device_profile(PT_P750W_ID);
        let set_half_cut = |t: &mut Template, half_cut: bool| {
            let tape = t.media.as_tape_mut().unwrap();
            tape.common.system = Some(System::BrotherPtouch { half_cut });
        };
        set_half_cut(&mut t, true);
        assert!(half_cut_blocker(&t, profile.as_ref(), None).is_none());
        assert!(
            half_cut_blocker(&t, profile.as_ref(), Some(&MaterialType::HeatShrink))
                .unwrap()
                .contains("full cuts only")
        );
        set_half_cut(&mut t, false);
        assert!(half_cut_blocker(&t, profile.as_ref(), None).is_some());
    }
}
