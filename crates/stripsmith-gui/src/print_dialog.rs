//! Print dialog: rows to print, preview strip, cut mode, chain printing,
//! tape check and the print job on a background thread.
//!
//! Nothing is sent before the user presses Print. The job prints a
//! snapshot of the document (`Workspace::print_snapshot`), so the shared
//! workspace stays unlocked while the printer is contacted.
//!
//! The job's result shows as toasts: a printed job as an ok toast, and the
//! dialog closes; a refused or failed job as an error toast, and the
//! dialog stays open with its tape check. The job's warnings and issues
//! show as one warning toast either way.

use eframe::egui::{
    self, Color32, ColorImage, Id, Modal, RichText, Stroke, TextureHandle, TextureOptions, Ui,
    pos2, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_app::{
    Completion, PrintOptions, PrintOutcome, PrintSnapshot, PrinterStore, Row, TapeCheck,
    job_warnings, tape_check,
};
use stripsmith_model::{Severity, Template};
use stripsmith_printer::error::Mm;
use stripsmith_render::PreviewOptions;

use crate::data_panel::{bound_data, missing_fields, row_hash};
use crate::files::{dialog_frame, primary_button, secondary_button};
use crate::printer_dialogs::error_with_link;
use crate::printer_panel::PrinterPanel;
use crate::state::Editor;
use crate::task::Task;
use crate::toasts::{Level, Link, Message, Toasts};
use crate::{tape_legend, theme};

/// Labels drawn in the preview strip; longer batches show the first ones.
const PREVIEW_LIMIT: usize = 24;
/// Height of a label in the preview strip, points.
const PREVIEW_HEIGHT: f32 = 46.0;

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

struct PreviewLabel {
    texture: TextureHandle,
    size: egui::Vec2,
}

/// Rendered preview strip of the rows to print.
struct Preview {
    key: (u64, Vec<u64>),
    labels: Vec<Result<PreviewLabel, String>>,
    length_mm: f64,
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

    /// Collects a finished job and shows its result as toasts; a printed
    /// job closes the dialog. Returns whether one finished.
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
        let n = editor.data.rows.len();
        match self.rows {
            RowChoice::All => (0..n).collect(),
            RowChoice::Selected => vec![editor.data.selected.min(n.saturating_sub(1))],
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

/// Runs the job: chain printing enabled opens a session if needed and
/// prints chained; disabled prints one job ending with feed and cut, and
/// inside an open session that job also ends the session, so no blank
/// finish page follows. `allow_mismatch` prints despite a type or colour
/// mismatch.
pub fn run_job(
    printer: &str,
    snapshot: PrintSnapshot,
    half_cut: bool,
    chain: ChainPrinting,
    allow_mismatch: bool,
) -> JobReport {
    let mut notes = Vec::new();
    let mut started = false;
    let fail = |notes: Vec<String>, e: stripsmith_app::AppError| JobReport {
        notes,
        result: JobResult::Failed(e.to_string()),
        issue_url: e.issue_url(),
    };
    let mut opts = PrintOptions {
        device: None,
        no_half_cut: !half_cut,
        auto: false,
        finish: false,
        allow_tape_mismatch: allow_mismatch,
    };
    let session_open = match PrinterStore::unlocked(printer).load() {
        Ok(s) => s.session.is_some(),
        Err(e) => return fail(notes, e),
    };
    match chain {
        ChainPrinting::Enabled => match stripsmith_app::start(Some(printer)) {
            Ok(out) => {
                notes.extend(out.warnings.iter().map(ToString::to_string));
                started = out.already_active.is_none();
            }
            Err(e) => {
                notes.extend(e.notes.iter().map(ToString::to_string));
                return fail(notes, e.error);
            }
        },
        ChainPrinting::Disabled if session_open => opts.finish = true,
        ChainPrinting::Disabled => opts.auto = true,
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
    let mut text = printed_text(&out, chain == ChainPrinting::Enabled);
    if started {
        text.push_str("; session started");
    }
    if let Some(s) = out.job.as_ref().and_then(|j| j.ended_session.as_ref()) {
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
    half_cut: bool,
) {
    let Some(printer) = panel.selected.clone() else {
        return;
    };
    editor.commit_pending();
    let rows: Vec<(usize, Row)> = d
        .row_indices(editor)
        .into_iter()
        .map(|i| (i + 1, bound_data(&editor.data.rows[i])))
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
    let chain = d.chain;
    let allow = d.allow_mismatch;
    d.job = Some(Task::spawn(
        ctx,
        format!("Printing {n} label{}", if n == 1 { "" } else { "s" }),
        move || run_job(&printer, snapshot, half_cut, chain, allow),
    ));
}

/// Renders the preview strip when the rows or the document changed.
fn refresh_preview(ctx: &egui::Context, editor: &Editor, d: &mut PrintDialog, indices: &[usize]) {
    let rows: Vec<Row> = indices
        .iter()
        .take(PREVIEW_LIMIT)
        .map(|i| bound_data(&editor.data.rows[*i]))
        .collect();
    let key = (editor.info().revision, rows.iter().map(row_hash).collect());
    if d.preview.as_ref().is_some_and(|p| p.key == key) {
        return;
    }
    let mut labels = Vec::new();
    let mut length_mm = 0.0;
    for (n, row) in rows.into_iter().enumerate() {
        let rendered = editor.ws().render_labels(&editor.doc, &[row]);
        labels.push(match rendered {
            Ok(mut v) if !v.is_empty() => {
                let label = v.remove(0);
                length_mm += label.length_mm;
                let img = label.preview(&PreviewOptions {
                    scale: 1.0,
                    show_printable_area: false,
                    show_margins: false,
                    show_bounds: false,
                });
                let size = [img.width() as usize, img.height() as usize];
                let max = ctx.input(|i| i.max_texture_side);
                if size[0] > max || size[1] > max {
                    Err("[canvas error]: Preview too large".to_owned())
                } else {
                    let image = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    let texture =
                        ctx.load_texture(format!("print-{n}"), image, TextureOptions::LINEAR);
                    Ok(PreviewLabel {
                        texture,
                        size: vec2(size[0] as f32, size[1] as f32),
                    })
                }
            }
            Ok(_) => Err("[canvas error]: Nothing rendered".to_owned()),
            Err(e) => Err(e.to_string()),
        });
    }
    d.preview = Some(Preview {
        key,
        labels,
        length_mm,
    });
}

/// Draws the preview strip: labels side by side, cut marks between them
/// and after the last one.
fn preview_strip(ui: &mut Ui, d: &PrintDialog, total: usize, half: bool) {
    let p = theme::current(ui);
    let Some(preview) = &d.preview else {
        return;
    };
    egui::ScrollArea::horizontal()
        .id_salt("print-preview")
        .max_height(PREVIEW_HEIGHT + 22.0)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, label) in preview.labels.iter().enumerate() {
                    match label {
                        Ok(l) => {
                            let w = l.size.x * PREVIEW_HEIGHT / l.size.y;
                            ui.add(
                                egui::Image::new((l.texture.id(), vec2(w, PREVIEW_HEIGHT)))
                                    .bg_fill(Color32::WHITE),
                            )
                            .on_hover_text(format!("Label {}", i + 1));
                        }
                        Err(e) => {
                            ui.add_sized(
                                [60.0, PREVIEW_HEIGHT],
                                egui::Label::new(RichText::new(icon::WARNING).color(p.error_text)),
                            )
                            .on_hover_text(e);
                        }
                    }
                    let last = i + 1 == preview.labels.len();
                    cut_mark(
                        ui,
                        &p,
                        if last { false } else { half },
                        !last || d.chain == ChainPrinting::Disabled,
                    );
                }
                if total > preview.labels.len() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("+{} more", total - preview.labels.len()))
                            .color(p.text_weak),
                    );
                }
                if d.chain == ChainPrinting::Enabled {
                    ui.add_space(6.0);
                    ui.label(RichText::new(icon::ARROW_LINE_RIGHT).color(p.text_weak))
                        .on_hover_text("Last label stays in the printer");
                }
            });
        });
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
    let missing: Vec<String> = indices
        .iter()
        .flat_map(|i| {
            missing_fields(&template, &editor.data.rows[*i])
                .into_iter()
                .map(move |f| format!("[data error]: Missing value `{f}` (row {})", i + 1))
        })
        .collect();
    let rows_total = editor.data.rows.len();
    let mut close = false;
    let mut print = false;
    let modal = Modal::new(Id::unique("print-dialog")).frame(dialog_frame(ctx)).show(ctx, |ui| {
        let p = theme::current(ui);
        ui.set_width(600.0);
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
        ui.add_space(8.0);

        egui::Grid::new("print-grid")
            .num_columns(2)
            .spacing([14.0, 10.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Rows").color(p.text_weak));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut d.rows, RowChoice::All, format!("All ({rows_total})"));
                    ui.radio_value(
                        &mut d.rows,
                        RowChoice::Selected,
                        format!("Selected (row {})", editor.data.selected + 1),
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
        let length = d.preview.as_ref().map_or(0.0, |p| p.length_mm);
        ui.label(
            RichText::new(format!(
                "{n} label{}, {} mm of labels",
                if n == 1 { "" } else { "s" },
                Mm(length)
            ))
            .color(p.text_weak),
        );
        preview_strip(ui, d, n, d.cut == CutChoice::HalfCut);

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
        start_job(ctx, editor, panel, d, d.cut == CutChoice::HalfCut);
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
